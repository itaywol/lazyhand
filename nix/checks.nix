# Evaluation checks for the NixOS and Home Manager modules.
# The package under test is a tiny stub so these checks do not rebuild lazyhand.
{
  self,
  pkgs,
  lib,
  nixpkgs,
  system,
}:
let
  stub = pkgs.runCommand "lazyhand-module-stub" { } ''
    mkdir -p \
      "$out/bin" \
      "$out/share/lazyhand/lua/lazyhand" \
      "$out/share/lazyhand/schemas" \
      "$out/share/bash-completion/completions" \
      "$out/share/zsh/site-functions" \
      "$out/share/fish/vendor_completions.d"
    cat > "$out/bin/lazyhand" <<'EOF'
    #!/bin/sh
    echo lazyhand-module-stub
    EOF
    chmod 755 "$out/bin/lazyhand"
    printf '%s\n' '-- stub' > "$out/share/lazyhand/lua/lazyhand.d.lua"
    printf '%s\n' 'return {}' > "$out/share/lazyhand/lua/lazyhand/test.lua"
    printf '%s\n' '{}' > "$out/share/lazyhand/schemas/manifest.schema.json"
    printf '%s\n' '{}' > "$out/share/lazyhand/schemas/lazyhand.toml.schema.json"
    cat > "$out/share/lazyhand/luarc.json" <<EOF
    {"Lua.workspace.library":["$out/share/lazyhand/lua"]}
    EOF
    printf '%s\n' 'lazyhand' > "$out/share/bash-completion/completions/lazyhand"
    printf '%s\n' '#compdef lazyhand' > "$out/share/zsh/site-functions/_lazyhand"
    printf '%s\n' 'complete -c lazyhand' > "$out/share/fish/vendor_completions.d/lazyhand.fish"
  '';

  bind = import ./bind.nix { inherit lib; };
  # builtins.match rejects store-path context in the pattern, which lib.hasInfix uses.
  contains = needle: haystack: lib.hasInfix (builtins.unsafeDiscardStringContext needle) haystack;
  plain = builtins.unsafeDiscardStringContext;
  bindOk =
    bind.isLoopback "127.0.0.1:7420"
    && bind.isLoopback "localhost:7420"
    && bind.isLoopback "[::1]:7420"
    && !(bind.isLoopback "0.0.0.0:7420")
    && !(bind.isLoopback "[::]:7420")
    && !(bind.isLoopback "100.64.0.10:7420")
    && bind.port "100.64.0.10:7420" == 7420
    && bind.parse "not-a-bind" == null;

  failedAssertions = eval: lib.filter (item: !item.assertion) eval.config.assertions;

  messages = eval: map (item: item.message) (failedAssertions eval);

  baseNixos =
    { ... }:
    {
      boot.isContainer = true;
      networking.hostName = "nixos-host";
      fileSystems."/" = {
        device = "/dev/disk/by-label/nixos";
        fsType = "ext4";
      };
      system.stateVersion = "25.11";
    };

  evalNixos =
    module:
    nixpkgs.lib.nixosSystem {
      inherit system;
      modules = [
        self.nixosModules.lazyhand
        baseNixos
        module
      ];
    };

  defaultPackage = evalNixos {
    services.lazyhand = {
      enable = true;
      bind = "127.0.0.1:7420";
    };
  };

  loopback = evalNixos {
    services.lazyhand = {
      enable = true;
      package = stub;
      bind = "127.0.0.1:7420";
      dynamicUser = false;
      environmentFile = "/run/secrets/lazyhand.env";
      roots = [
        {
          id = "workspace";
          path = "/var/lib/lazyhand/workspace";
        }
      ];
      settings = {
        daemon.auth.bearer.token_secret = "LAZYHAND_DAEMON_TOKEN";
        providers.example = {
          kind = "openai_compat";
          api_key.secret = "op://example.1password.com/vault/item/credential";
        };
      };
    };
  };

  remoteAuth = evalNixos {
    services.lazyhand = {
      enable = true;
      package = stub;
      bind = "100.64.0.10:7420";
      dynamicUser = true;
      openFirewall = true;
      roots = [
        {
          id = "workspace";
          path = "/var/lib/lazyhand/workspace";
        }
      ];
      settings.daemon.auth = {
        methods = [ "bearer" ];
        bearer.token_secret = "LAZYHAND_DAEMON_TOKEN";
      };
    };
  };

  customState = evalNixos {
    services.lazyhand = {
      enable = true;
      package = stub;
      stateDir = "/srv/lazyhand";
      roots = [
        {
          id = "workspace";
          path = "/srv/lazyhand/workspace";
        }
      ];
    };
  };

  remoteNoAuth = evalNixos {
    services.lazyhand = {
      enable = true;
      package = stub;
      bind = "100.64.0.10:7420";
    };
  };

  storeSecret = evalNixos {
    services.lazyhand = {
      enable = true;
      package = stub;
      environmentFile = "/nix/store/eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee-lazyhand.env";
    };
  };

  storeRoot = evalNixos {
    services.lazyhand = {
      enable = true;
      package = stub;
      environmentFile = "/nix/store";
    };
  };

  relativeSecret = evalNixos {
    services.lazyhand = {
      enable = true;
      package = stub;
      environmentFile = "lazyhand.env";
    };
  };

  ourFailures =
    eval:
    lib.filter (item: lib.hasInfix "services.lazyhand" (item.message or "")) (failedAssertions eval);

  loopbackService = loopback.config.systemd.services.lazyhand;
  loopbackUnit = loopbackService.serviceConfig;
  remoteService = remoteAuth.config.systemd.services.lazyhand;
  remoteUnit = remoteService.serviceConfig;
  customUnit = customState.config.systemd.services.lazyhand.serviceConfig;
  quotedRoot = path: "-\"${path}\"";

  nixosProblems = lib.filter (problem: problem != "") [
    (lib.optionalString (!bindOk) "bind classification")
    (lib.optionalString (ourFailures loopback != [ ])
      "loopback should be accepted: ${
        lib.concatMapStringsSep " | " (item: item.message) (ourFailures loopback)
      }"
    )
    (lib.optionalString (ourFailures defaultPackage != [ ])
      "default package eval should be accepted: ${
        lib.concatMapStringsSep " | " (item: item.message) (ourFailures defaultPackage)
      }"
    )
    (lib.optionalString (
      defaultPackage.config.services.lazyhand.package.outPath
      != self.packages.${system}.lazyhand-managed.outPath
    ) "services.lazyhand.package default is not lazyhand-managed")
    (lib.optionalString (ourFailures remoteAuth != [ ])
      "authenticated non-loopback should be accepted: ${
        lib.concatMapStringsSep " | " (item: item.message) (ourFailures remoteAuth)
      }"
    )
    (lib.optionalString (
      !(lib.any (lib.hasInfix "not a loopback") (messages remoteNoAuth))
    ) "non-loopback without auth was accepted")
    (lib.optionalString (
      !(lib.any (lib.hasInfix "Nix store") (messages storeSecret))
    ) "store environmentFile was accepted")
    (lib.optionalString (
      !(lib.any (lib.hasInfix "Nix store") (messages storeRoot))
    ) "bare /nix/store environmentFile was accepted")
    (lib.optionalString (
      !(lib.any (lib.hasInfix "absolute path") (messages relativeSecret))
    ) "relative environmentFile was accepted")
    (lib.optionalString (
      !loopback.config.users.users.lazyhand.isSystemUser
      || loopback.config.users.users.lazyhand.group != "lazyhand"
      || !(loopback.config.users.groups ? lazyhand)
    ) "dedicated lazyhand user/group was not created")
    (lib.optionalString (
      remoteAuth.config.users.users ? lazyhand
    ) "dynamicUser created a static lazyhand user")
    (lib.optionalString (
      loopbackUnit.Restart != "on-failure"
    ) "Restart=${toString loopbackUnit.Restart}")
    (lib.optionalString (!loopbackUnit.NoNewPrivileges) "NoNewPrivileges")
    (lib.optionalString (!loopbackUnit.PrivateTmp) "PrivateTmp")
    (lib.optionalString (
      loopbackUnit.ProtectSystem != "strict"
    ) "ProtectSystem=${toString loopbackUnit.ProtectSystem}")
    (lib.optionalString (
      loopbackUnit.ProtectHome != "read-only"
    ) "ProtectHome=${toString loopbackUnit.ProtectHome}")
    (lib.optionalString (
      loopbackUnit.StateDirectory != "lazyhand"
    ) "StateDirectory=${toString loopbackUnit.StateDirectory}")
    (lib.optionalString (ourFailures customState != [ ])
      "custom stateDir should be accepted: ${
        lib.concatMapStringsSep " | " (item: item.message) (ourFailures customState)
      }"
    )
    (lib.optionalString (
      customUnit ? StateDirectory
    ) "custom stateDir still set StateDirectory=${toString customUnit.StateDirectory}")
    (lib.optionalString (
      customUnit.WorkingDirectory != "/srv/lazyhand"
    ) "custom WorkingDirectory=${toString customUnit.WorkingDirectory}")
    (lib.optionalString (
      !(lib.elem "d /srv/lazyhand 0750 lazyhand lazyhand - -" customState.config.systemd.tmpfiles.rules)
    ) "custom stateDir tmpfiles rule missing")
    (lib.optionalString (
      !(lib.hasPrefix "+" (toString loopbackUnit.ExecStartPre))
    ) "missing roots are not created before the mount namespace")
    (lib.optionalString (
      !(lib.hasPrefix "+" (toString remoteUnit.ExecStartPre))
    ) "dynamicUser roots are not created before the mount namespace")
    (lib.optionalString (
      !(lib.hasPrefix "+" (toString customUnit.ExecStartPre))
    ) "custom stateDir roots are not created before the mount namespace")
    (lib.optionalString (
      !(lib.elem (quotedRoot "/var/lib/lazyhand/workspace") (lib.toList loopbackUnit.ReadWritePaths))
    ) "loopback root is not a quoted optional ReadWritePaths entry")
    (lib.optionalString (
      !(lib.elem (quotedRoot "/var/lib/lazyhand/workspace") (lib.toList remoteUnit.ReadWritePaths))
    ) "dynamicUser ReadWritePaths=${builtins.toJSON remoteUnit.ReadWritePaths}")
    (lib.optionalString (
      !(lib.elem (quotedRoot "/srv/lazyhand/workspace") (lib.toList customUnit.ReadWritePaths))
    ) "custom stateDir ReadWritePaths=${builtins.toJSON customUnit.ReadWritePaths}")
    (lib.optionalString (
      remoteUnit.StateDirectory != "lazyhand"
    ) "dynamicUser StateDirectory=${toString remoteUnit.StateDirectory}")
    (lib.optionalString (
      loopbackUnit.EnvironmentFile != "/run/secrets/lazyhand.env"
    ) "EnvironmentFile=${toString loopbackUnit.EnvironmentFile}")
    (lib.optionalString (loopbackUnit.User != "lazyhand") "User=${toString loopbackUnit.User}")
    (lib.optionalString (loopbackUnit.Group != "lazyhand") "Group=${toString loopbackUnit.Group}")
    (lib.optionalString (loopbackUnit ? DynamicUser) "dedicated user set DynamicUser")
    (lib.optionalString (
      !remoteService.serviceConfig.DynamicUser
    ) "dynamicUser did not set DynamicUser")
    (lib.optionalString (
      !(lib.elem 7420 remoteAuth.config.networking.firewall.allowedTCPPorts)
    ) "firewall did not open 7420")
    (lib.optionalString (
      !(lib.elem (quotedRoot "/var/lib/lazyhand/workspace") (lib.toList loopbackUnit.ReadWritePaths))
    ) "ReadWritePaths=${builtins.toJSON loopbackUnit.ReadWritePaths}")
    (lib.optionalString (
      !(lib.elem stub.outPath (map (pkg: pkg.outPath) loopbackService.path))
    ) "lazyhand package is not on the service path")
    (lib.optionalString (lib.any (
      pkg: lib.hasInfix "1password" (pkg.pname or pkg.name or "")
    ) loopbackService.path) "unfree 1password cli is on the default service path")
    (lib.optionalString (
      !(lib.hasInfix "daemon --config /etc/lazyhand/lazyhand.toml" (toString loopbackUnit.ExecStart))
    ) "ExecStart=${toString loopbackUnit.ExecStart}")
    (lib.optionalString (lib.hasInfix "/nix/store/" loopbackUnit.EnvironmentFile) "EnvironmentFile points into the Nix store")
  ];

  hmBaseOptions =
    { ... }:
    {
      options.assertions = lib.mkOption {
        type = lib.types.listOf lib.types.unspecified;
        default = [ ];
      };
      options.home.packages = lib.mkOption {
        type = lib.types.listOf lib.types.package;
        default = [ ];
      };
      options.xdg.configFile = lib.mkOption {
        type = lib.types.attrsOf (
          lib.types.submodule {
            options = {
              text = lib.mkOption {
                type = lib.types.nullOr lib.types.lines;
                default = null;
              };
              source = lib.mkOption {
                type = lib.types.nullOr lib.types.path;
                default = null;
              };
            };
          }
        );
        default = { };
      };
    };

  hmModernVscode =
    { ... }:
    {
      options.programs.vscode = {
        enable = lib.mkOption {
          type = lib.types.bool;
          default = false;
        };
        profiles = lib.mkOption {
          type = lib.types.attrsOf (
            lib.types.submodule {
              options.userSettings = lib.mkOption {
                type = lib.types.attrs;
                default = { };
              };
            }
          );
          default = { };
        };
      };
    };

  hmLegacyVscode =
    { ... }:
    {
      options.programs.vscode = {
        enable = lib.mkOption {
          type = lib.types.bool;
          default = false;
        };
        userSettings = lib.mkOption {
          type = lib.types.attrs;
          default = { };
        };
      };
    };

  evalHm =
    modules:
    lib.evalModules {
      specialArgs = { inherit pkgs; };
      modules = [
        hmBaseOptions
        self.homeManagerModules.lazyhand
      ]
      ++ modules;
    };

  hmDefaultPackage = evalHm [
    {
      programs.lazyhand.enable = true;
    }
  ];

  hm = evalHm [
    hmModernVscode
    {
      programs.vscode.enable = true;
      programs.lazyhand = {
        enable = true;
        package = stub;
        remote.tokenSecret = "LAZYHAND_DAEMON_TOKEN";
        settings.defaults.provider = "ollama";
        ide.luaLs.enable = true;
        ide.vscode.enable = true;
      };
    }
  ];

  hmLegacy = evalHm [
    hmLegacyVscode
    {
      programs.vscode.enable = true;
      programs.lazyhand = {
        enable = true;
        package = stub;
        ide.vscode.enable = true;
      };
    }
  ];

  hmBadSecret = evalHm [
    {
      programs.lazyhand = {
        enable = true;
        package = stub;
        remote.tokenSecret = "/nix/store/eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee-token";
      };
    }
  ];

  hmStoreRoot = evalHm [
    {
      programs.lazyhand = {
        enable = true;
        package = stub;
        remote.tokenSecret = "/nix/store";
      };
    }
  ];

  hmFiles = hm.config.xdg.configFile;
  hmSettings = hm.config.programs.vscode.profiles.default.userSettings;
  hmLegacySettings = hmLegacy.config.programs.vscode.userSettings;
  share = "${stub}/share/lazyhand";
  hmProblems = lib.filter (problem: problem != "") [
    (lib.optionalString (!bindOk) "bind classification")
    (lib.optionalString (
      !(lib.elem stub.outPath (map (pkg: pkg.outPath) hm.config.home.packages))
    ) "package was not added to home.packages")
    (lib.optionalString (
      hmDefaultPackage.config.programs.lazyhand.package.outPath
      != self.packages.${system}.lazyhand-managed.outPath
    ) "programs.lazyhand.package default is not lazyhand-managed")
    (lib.optionalString (
      hmFiles."lazyhand/luarc.json".source != "${share}/luarc.json"
    ) "luarc.json is not the package store path")
    (lib.optionalString (
      !(contains "${share}/schemas/manifest.schema.json" hmFiles."lazyhand/vscode.json".text)
      || !(contains "${share}/schemas/lazyhand.toml.schema.json" hmFiles."lazyhand/vscode.json".text)
    ) "vscode schema file does not point at the package schemas")
    (lib.optionalString (
      hmSettings."evenBetterToml.schema.associations"."lazyhand.toml"
      != plain "${share}/schemas/lazyhand.toml.schema.json"
      || hmSettings."Lua.workspace.library" != [ (plain "${share}/lua") ]
      || hmSettings."yaml.schemas".${plain "${share}/schemas/manifest.schema.json"} != "manifest.yaml"
    ) "programs.vscode.profiles.default.userSettings schema associations did not match")
    (lib.optionalString (
      hmLegacySettings."evenBetterToml.schema.associations"."lazyhand.toml"
      != plain "${share}/schemas/lazyhand.toml.schema.json"
    ) "programs.vscode.userSettings fallback did not match")
    (lib.optionalString (failedAssertions hm != [ ])
      "home manager assertions failed: ${
        lib.concatMapStringsSep " | " (item: item.message) (failedAssertions hm)
      }"
    )
    (lib.optionalString (
      !(lib.any (lib.hasInfix "Nix store") (messages hmBadSecret))
    ) "store tokenSecret was accepted")
    (lib.optionalString (
      !(lib.any (lib.hasInfix "Nix store") (messages hmStoreRoot))
    ) "bare /nix/store tokenSecret was accepted")
  ];
in
{
  home-manager-module =
    pkgs.runCommand "lazyhand-home-manager-module"
      {
        nativeBuildInputs = [ pkgs.jq ];
        toml = hmFiles."lazyhand/lazyhand.toml".source;
        vscode = pkgs.writeText "vscode.json" hmFiles."lazyhand/vscode.json".text;
        inherit stub;
      }
      ''
        set -eu
        test -x "$stub/bin/lazyhand"
        test -s "$stub/share/bash-completion/completions/lazyhand"
        test -s "$stub/share/zsh/site-functions/_lazyhand"
        test -s "$stub/share/fish/vendor_completions.d/lazyhand.fish"
        test -s "$stub/share/lazyhand/luarc.json"
        grep -q -F '[daemon.auth.bearer]' "$toml"
        grep -q -F 'token_secret = "LAZYHAND_DAEMON_TOKEN"' "$toml"
        grep -q -F 'ollama' "$toml"
        if grep -F '[remote]' "$toml"; then
          echo "lazyhand.toml must not contain a [remote] table" >&2
          exit 1
        fi
        grep -q -F "$stub/share/lazyhand/schemas/manifest.schema.json" "$vscode"
        grep -q -F "$stub/share/lazyhand/schemas/lazyhand.toml.schema.json" "$vscode"
        jq -e . "$vscode" >/dev/null
        if grep -F 'super-secret-token-value' "$toml" "$vscode"; then
          echo "secret value leaked into the Home Manager config" >&2
          exit 1
        fi
        if grep -F '_1password-cli' "$toml" "$vscode"; then
          echo "unfree 1password cli must not be a default dependency" >&2
          exit 1
        fi
        ${lib.optionalString (hmProblems != [ ]) ''
          echo 'home manager module eval checks failed: ${lib.concatStringsSep "; " hmProblems}' >&2
          exit 1
        ''}
        touch "$out"
      '';
}
// lib.optionalAttrs (lib.hasSuffix "-linux" system) {
  nixos-module =
    pkgs.runCommand "lazyhand-nixos-module"
      {
        toml = loopback.config.environment.etc."lazyhand/lazyhand.toml".source;
        ensureRoots = lib.removePrefix "+" (toString loopbackUnit.ExecStartPre);
        dynamicEnsureRoots = lib.removePrefix "+" (toString remoteUnit.ExecStartPre);
      }
      ''
        set -eu
        grep -q -F '127.0.0.1:7420' "$toml"
        grep -q -F '[ ! -e "$root" ]' "$ensureRoots"
        grep -q -F 'chown --reference="$state_dir"' "$ensureRoots"
        grep -q -F 'is a symlink' "$ensureRoots"
        grep -q -F '/var/lib/lazyhand/workspace' "$ensureRoots"
        grep -q -F '[ ! -e "$root" ]' "$dynamicEnsureRoots"
        grep -q -F 'chown --reference="$state_dir"' "$dynamicEnsureRoots"
        grep -q -F '/var/lib/lazyhand/workspace' "$dynamicEnsureRoots"
        grep -q -F '[daemon.auth.bearer]' "$toml"
        grep -q -F 'token_secret = "LAZYHAND_DAEMON_TOKEN"' "$toml"
        grep -q -F 'kind = "openai_compat"' "$toml"
        grep -q -F 'op://example.1password.com/vault/item/credential' "$toml"
        grep -q -F 'workspace' "$toml"
        if grep -F 'TELEGRAM_BOT_TOKEN' "$toml" || grep -F 'methods = ["token"]' "$toml" || grep -F '[remote]' "$toml"; then
          echo "generated lazyhand.toml does not match the daemon schema" >&2
          exit 1
        fi
        if grep -F '/run/secrets/lazyhand.env' "$toml"; then
          echo "environmentFile path must stay out of lazyhand.toml" >&2
          exit 1
        fi
        if grep -E 'sk-|ghp_|xoxb-|AKIA|super-secret-token-value' "$toml"; then
          echo "secret value leaked into lazyhand.toml" >&2
          exit 1
        fi
        if grep -F '_1password-cli' "$toml"; then
          echo "unfree 1password cli must not be a default dependency" >&2
          exit 1
        fi
        ${lib.optionalString (nixosProblems != [ ]) ''
          echo 'nixos module eval checks failed: ${lib.concatStringsSep "; " nixosProblems}' >&2
          exit 1
        ''}
        touch "$out"
      '';
}
