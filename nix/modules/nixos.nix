{
  config,
  lib,
  pkgs,
  ...
}:
let
  cfg = config.services.lazyhand;
  bind = import ../bind.nix { inherit lib; };
  settingsFormat = pkgs.formats.toml { };
  parsedBind = bind.parse cfg.bind;
  daemonSettings = cfg.settings.daemon or { };
  authSettings = daemonSettings.auth or { };
  authMethods = authSettings.methods or [ ];
  authConfigured = builtins.isList authMethods && authMethods != [ ];
  bearerSecret = (authSettings.bearer or { }).token_secret or "";
  bearerSelected = authConfigured && lib.elem "bearer" authMethods;
  inNixStore = path: path == "/nix/store" || lib.hasPrefix "/nix/store/" path;
  stateDirIsDefault = cfg.stateDir == "/var/lib/lazyhand";
  dedicatedUser = cfg.enable && !cfg.dynamicUser && cfg.user == "lazyhand";
  dedicatedGroup = cfg.enable && !cfg.dynamicUser && cfg.group == "lazyhand";
  rootPaths = map (root: root.path) cfg.roots;
  systemdQuote = path: "\"" + lib.replaceStrings [ "\\" "\"" ] [ "\\\\" "\\\"" ] path + "\"";
  readWritePaths = lib.unique (
    map systemdQuote cfg.readWritePaths
    ++ map (path: "-${systemdQuote path}") rootPaths
    ++ lib.optional (!stateDirIsDefault) (systemdQuote cfg.stateDir)
  );
  pathHasControl = path: lib.any (char: char == "\n" || char == "\r") (lib.stringToCharacters path);
  ensureRootDirectories = pkgs.writeShellScript "lazyhand-ensure-roots" ''
        set -eu
        set -o pipefail
        state_dir=${lib.escapeShellArg cfg.stateDir}
        fail() {
          echo "$1" >&2
          exit 1
        }
        check_parents() {
          root=$1
          parent=''${root%/*}
          while [ -n "$parent" ] && [ "$parent" != "/" ]; do
            if [ -L "$parent" ]; then
              if [ "$parent" != "$state_dir" ]; then
                fail "lazyhand root $root has a symlinked parent $parent"
              fi
              target=$(${pkgs.coreutils}/bin/readlink -f -- "$state_dir") || fail "lazyhand state directory $state_dir is a dangling symlink"
              if [ ! -d "$target" ] || [ -L "$target" ]; then
                fail "lazyhand state directory $state_dir does not resolve to a directory"
              fi
            elif [ -e "$parent" ] && [ ! -d "$parent" ]; then
              fail "lazyhand root $root parent $parent is not a directory"
            fi
            next=''${parent%/*}
            if [ "$next" = "$parent" ]; then
              break
            fi
            parent=$next
          done
        }
        ensure_parents() {
          root=$1
          parent=''${root%/*}
          missing=""
          while [ -n "$parent" ] && [ "$parent" != "/" ] && [ ! -e "$parent" ]; do
            missing="$parent''${missing:+
    }$missing"
            next=''${parent%/*}
            if [ "$next" = "$parent" ]; then
              break
            fi
            parent=$next
          done
          if [ -n "$missing" ]; then
            printf '%s\n' "$missing" | while IFS= read -r dir; do
              ${pkgs.coreutils}/bin/mkdir -- "$dir"
            done
          fi
        }
        ${lib.concatMapStrings (path: ''
          root=${lib.escapeShellArg path}
          if [ -L "$root" ]; then
            fail "lazyhand root $root is a symlink"
          elif [ ! -e "$root" ]; then
            check_parents "$root"
            ensure_parents "$root"
            ${pkgs.coreutils}/bin/mkdir -- "$root"
            if [ -L "$root" ] || [ ! -d "$root" ]; then
              fail "lazyhand root $root was not created as a directory"
            fi
            ${pkgs.coreutils}/bin/chown --reference="$state_dir" -- "$root"
            ${pkgs.coreutils}/bin/chmod 0750 -- "$root"
          elif [ ! -d "$root" ]; then
            fail "lazyhand root $root exists and is not a directory"
          fi
        '') rootPaths}
  '';
  generatedSettings = lib.recursiveUpdate cfg.settings {
    daemon = {
      bind = cfg.bind;
      state_dir = cfg.stateDir;
    }
    // lib.optionalAttrs (cfg.roots != [ ]) {
      roots = map (root: {
        inherit (root) id path;
      }) cfg.roots;
    };
  };
  configFile = settingsFormat.generate "lazyhand.toml" generatedSettings;
in
{
  options.services.lazyhand = {
    enable = lib.mkEnableOption "the Lazyhand daemon";

    package = lib.mkPackageOption pkgs "lazyhand-managed" {
      extraDescription = ''
        Defaults to the flake's `lazyhand-managed` package, which omits
        host-modifying `setup` and `init`. Apply `overlays.default` from the
        Lazyhand flake, or set this to
        `inputs.lazyhand.packages.''${pkgs.stdenv.hostPlatform.system}.lazyhand-managed`.
        Override with `packages.''${pkgs.stdenv.hostPlatform.system}.lazyhand`
        to keep `setup` and `init`.
      '';
    };

    user = lib.mkOption {
      type = lib.types.str;
      default = "lazyhand";
      description = ''
        System user for the daemon. When `dynamicUser` is true, no static
        account is created; systemd still uses this name for the dynamic user.
      '';
    };

    group = lib.mkOption {
      type = lib.types.str;
      default = "lazyhand";
      description = ''
        System group for the daemon. When `dynamicUser` is true, no static
        group is created; systemd still uses this name for the dynamic user.
      '';
    };

    dynamicUser = lib.mkOption {
      type = lib.types.bool;
      default = false;
      description = ''
        Run the daemon as a systemd dynamic user named `user`/`group`.
        When false, a dedicated `lazyhand` system user and group are created
        when those names are left at their defaults.
      '';
    };

    openFirewall = lib.mkOption {
      type = lib.types.bool;
      default = false;
      description = "Open the TCP port from `bind` in the firewall.";
    };

    bind = lib.mkOption {
      type = lib.types.str;
      default = "127.0.0.1:7420";
      example = "100.64.0.10:7420";
      description = ''
        `host:port` the daemon listens on. Written to `daemon.bind` in
        `/etc/lazyhand/lazyhand.toml`. A non-loopback address requires
        `settings.daemon.auth.methods` to be a non-empty list, for example
        `[ "bearer" ]`, with the secret name in `settings.daemon.auth.bearer.token_secret`.
      '';
    };

    stateDir = lib.mkOption {
      type = lib.types.str;
      default = "/var/lib/lazyhand";
      example = "/var/lib/lazyhand";
      description = ''
        Daemon state directory, written to `daemon.state_dir`.
        The default is systemd `StateDirectory=lazyhand`.
        Another path is created with tmpfiles and requires `dynamicUser = false`
        so the dedicated user owns it. `StateDirectory=lazyhand` is set only
        for the default path.
      '';
    };

    roots = lib.mkOption {
      type = lib.types.listOf (
        lib.types.submodule {
          options = {
            id = lib.mkOption {
              type = lib.types.strMatching "[A-Za-z0-9][A-Za-z0-9_-]*";
              description = "Stable id for this workflow root.";
              example = "workspace";
            };
            path = lib.mkOption {
              type = lib.types.str;
              description = "Absolute directory the daemon may read and write. Not a Nix store path.";
              example = "/var/lib/lazyhand/workspace";
            };
          };
        }
      );
      default = [ ];
      example = lib.literalExpression ''
        [
          {
            id = "workspace";
            path = "/var/lib/lazyhand/workspace";
          }
        ]
      '';
      description = ''
        Workflow roots written to `daemon.roots` and added to `ReadWritePaths`.
        A missing root directory is created before the daemon starts, owned so
        the daemon can write to it. The root is listed in `ReadWritePaths` with
        a `-` prefix so a missing directory does not fail mount-namespace setup
        before that helper runs. The helper fails the unit if the root cannot
        be created. A root that already exists keeps its owner and mode. A root
        path that is a symlink, or that exists and is not a directory, fails
        the service start.
      '';
    };

    settings = lib.mkOption {
      type = lib.types.submodule {
        freeformType = settingsFormat.type;
      };
      default = { };
      example = lib.literalExpression ''
        {
          daemon.auth = {
            methods = [ "bearer" ];
            bearer.token_secret = "LAZYHAND_DAEMON_TOKEN";
          };
          providers.example = {
            kind = "openai_compat";
            api_key.secret = "op://example.1password.com/vault/item/credential";
          };
        }
      '';
      description = ''
        Freeform `lazyhand.toml` written to `/etc/lazyhand/lazyhand.toml`.
        `daemon.bind`, `daemon.state_dir`, and `daemon.roots` are filled from
        the module options. The file is in the Nix store: name secrets
        (`daemon.auth.bearer.token_secret`, provider `api_key.secret`) or use
        `op://` references. Do not put `token_secret` directly under
        `daemon.auth`. Secret values belong in `environmentFile`.
      '';
    };

    environmentFile = lib.mkOption {
      type = lib.types.nullOr lib.types.str;
      default = null;
      example = "/run/secrets/lazyhand.env";
      description = ''
        systemd `EnvironmentFile` for runtime secrets such as
        `OP_SERVICE_ACCOUNT_TOKEN`, `TELEGRAM_BOT_TOKEN`, and `LAZYHAND_DAEMON_TOKEN`.
        Pass an absolute string path outside the Nix store. `/nix/store` and
        any path under `/nix/store/` are refused so secret values are not copied
        into the store.
      '';
    };

    extraPackages = lib.mkOption {
      type = lib.types.listOf lib.types.package;
      default = [ ];
      example = lib.literalExpression "[ pkgs._1password-cli ]";
      description = ''
        Extra packages on the daemon `PATH`. Empty by default.
        `pkgs._1password-cli` is unfree: opt in here and set
        `nixpkgs.config.allowUnfree`. This module never adds it on its own.
      '';
    };

    readWritePaths = lib.mkOption {
      type = lib.types.listOf lib.types.str;
      default = [ ];
      example = [ "/var/lib/lazyhand/workspace" ];
      description = ''
        Extra directories the service may write. Root paths are added automatically.
        `ProtectHome` stays `read-only` except for these paths.
      '';
    };

    protectHome = lib.mkOption {
      type = lib.types.either lib.types.bool (
        lib.types.enum [
          "read-only"
          "tmpfs"
        ]
      );
      default = "read-only";
      description = "systemd `ProtectHome` for the daemon.";
    };
  };

  config = lib.mkIf cfg.enable {
    assertions = [
      {
        assertion = parsedBind != null && parsedBind.port > 0 && parsedBind.port < 65536;
        message = "services.lazyhand.bind must be host:port (for example 127.0.0.1:7420).";
      }
      {
        assertion = bind.isLoopback cfg.bind || authConfigured;
        message = ''
          services.lazyhand.bind is ${cfg.bind}, which is not a loopback address.
          Set settings.daemon.auth.methods to a non-empty list (for example
          [ "bearer" ]) before listening beyond loopback. Put the secret name
          at settings.daemon.auth.bearer.token_secret, for example
          "LAZYHAND_DAEMON_TOKEN". Keep the token value in environmentFile
          (for example /run/secrets/lazyhand.env).
        '';
      }
      {
        assertion = !bearerSelected || (builtins.isString bearerSecret && bearerSecret != "");
        message = ''
          settings.daemon.auth.methods includes "bearer", which requires
          settings.daemon.auth.bearer.token_secret. That value is a secret
          name such as "LAZYHAND_DAEMON_TOKEN", not the token itself.
        '';
      }
      {
        assertion =
          cfg.environmentFile == null
          || (lib.hasPrefix "/" cfg.environmentFile && !inNixStore cfg.environmentFile);
        message = ''
          services.lazyhand.environmentFile must be an absolute path outside the
          Nix store ("/nix/store" or "/nix/store/..."). Use a runtime path such as
          /run/secrets/lazyhand.env so secret values are never copied to /nix/store.
        '';
      }
      {
        assertion = stateDirIsDefault || !cfg.dynamicUser;
        message = ''
          services.lazyhand.stateDir other than /var/lib/lazyhand needs
          dynamicUser = false so the dedicated user owns that directory.
        '';
      }
      {
        assertion = lib.all (
          root: lib.hasPrefix "/" root.path && !inNixStore root.path && !pathHasControl root.path
        ) cfg.roots;
        message = "services.lazyhand.roots paths must be absolute, outside the Nix store, and contain no newline.";
      }
      {
        assertion = lib.all (path: lib.hasPrefix "/" path && !pathHasControl path) cfg.readWritePaths;
        message = "services.lazyhand.readWritePaths must be absolute and contain no newline.";
      }
    ];

    environment.etc."lazyhand/lazyhand.toml" = {
      source = configFile;
      mode = "0444";
    };

    users.users.lazyhand = lib.mkIf dedicatedUser {
      isSystemUser = true;
      group = cfg.group;
      home = cfg.stateDir;
      createHome = true;
    };

    users.groups.lazyhand = lib.mkIf dedicatedGroup { };

    networking.firewall.allowedTCPPorts = lib.optionals (cfg.openFirewall && parsedBind != null) [
      parsedBind.port
    ];

    systemd.tmpfiles.rules = lib.optional (
      !stateDirIsDefault && !cfg.dynamicUser
    ) "d ${cfg.stateDir} 0750 ${cfg.user} ${cfg.group} - -";

    systemd.services.lazyhand = {
      description = "Lazyhand daemon";
      wantedBy = [ "multi-user.target" ];
      after = [ "network.target" ];
      wants = [ "network.target" ];
      path = [ cfg.package ] ++ cfg.extraPackages;
      unitConfig.Documentation = "https://github.com/itaywol/lazyhand/blob/main/docs/guides/nix.mdx";
      serviceConfig = {
        ExecStart = "${lib.getExe' cfg.package "lazyhand"} daemon --config /etc/lazyhand/lazyhand.toml";
        WorkingDirectory = cfg.stateDir;
        User = cfg.user;
        Group = cfg.group;
        Restart = "on-failure";
        NoNewPrivileges = true;
        PrivateTmp = true;
        ProtectSystem = "strict";
        ProtectHome = cfg.protectHome;
      }
      // lib.optionalAttrs stateDirIsDefault { StateDirectory = "lazyhand"; }
      // lib.optionalAttrs cfg.dynamicUser { DynamicUser = true; }
      // lib.optionalAttrs (cfg.environmentFile != null) {
        EnvironmentFile = cfg.environmentFile;
      }
      // lib.optionalAttrs (readWritePaths != [ ]) {
        ReadWritePaths = readWritePaths;
      }
      // lib.optionalAttrs (rootPaths != [ ]) {
        ExecStartPre = "+${ensureRootDirectories}";
      };
    };
  };
}
