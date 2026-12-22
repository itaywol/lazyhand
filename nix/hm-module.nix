{
  config,
  lib,
  pkgs,
  options,
  ...
}:
let
  cfg = config.programs.lazyhand;
  settingsFormat = pkgs.formats.toml { };
  share = "${cfg.package}/share/lazyhand";
  luaLibrary = "${share}/lua";
  luarc = "${share}/luarc.json";
  manifestSchema = "${share}/schemas/manifest.schema.json";
  tomlSchema = "${share}/schemas/lazyhand.toml.schema.json";
  # builtins.toJSON rejects store-path context. The path text stays in the
  # JSON; home.packages keeps the package itself reachable.
  plain = builtins.unsafeDiscardStringContext;
  inNixStore = path: path == "/nix/store" || lib.hasPrefix "/nix/store/" path;
  # The remote client reads [daemon.auth.bearer].token_secret. It has no
  # [remote] table; the URL is a command-line flag.
  bearerFromOption = lib.optionalAttrs (cfg.remote.tokenSecret != null) {
    daemon.auth = {
      methods = [ "bearer" ];
      bearer.token_secret = cfg.remote.tokenSecret;
    };
  };
  # Explicit settings win over the tokenSecret convenience option.
  settingsValue = lib.recursiveUpdate bearerFromOption (removeAttrs cfg.settings [ "remote" ]);
  schemaSettings = {
    "yaml.schemas".${plain manifestSchema} = "manifest.yaml";
    "evenBetterToml.schema.associations"."lazyhand.toml" = plain tomlSchema;
    "Lua.workspace.library" = [ (plain luaLibrary) ];
  };
  vscodeJson = ''
    {
      "yaml.schemas": {
        "${manifestSchema}": "manifest.yaml"
      },
      "evenBetterToml.schema.associations": {
        "lazyhand.toml": "${tomlSchema}"
      },
      "Lua.workspace.library": [
        "${luaLibrary}"
      ]
    }
  '';
  schemaAssociations = cfg.ide.vscode.enable || cfg.ide.jsonSchemas.enable;
  hasVscode = options ? programs && options.programs ? vscode;
  # Home Manager 25.11 deprecates programs.vscode.userSettings. Current
  # Home Manager removes it in favor of profiles.default.userSettings.
  vscodeHasProfiles = hasVscode && options.programs.vscode ? profiles;
  vscodeHasUserSettings = hasVscode && options.programs.vscode ? userSettings;
in
{
  options.programs.lazyhand = {
    enable = lib.mkEnableOption "Lazyhand";

    package = lib.mkPackageOption pkgs "lazyhand" {
      extraDescription = ''
        Apply `overlays.default` from the Lazyhand flake, or set this to
        `inputs.lazyhand.packages.''${pkgs.stdenv.hostPlatform.system}.lazyhand`.
        Installing the package wires its bash, zsh, and fish completions into
        the Home Manager profile.
      '';
    };

    settings = lib.mkOption {
      type = lib.types.submodule {
        freeformType = settingsFormat.type;
      };
      default = { };
      example = lib.literalExpression ''
        {
          defaults.provider = "ollama";
        }
      '';
      description = ''
        Freeform `lazyhand.toml` written to `~/.config/lazyhand/lazyhand.toml`.
        The file is in the Nix store. Reference secret names or `op://` references,
        not secret values.
      '';
    };

    remote = {
      url = lib.mkOption {
        type = lib.types.nullOr lib.types.str;
        default = null;
        example = "http://100.64.0.10:7420";
        description = ''
          Daemon base URL for the operator's own commands. This is not written
          to `lazyhand.toml`: the client has no `[remote]` table. Pass it as
          `lazyhand tui --connect`, `lazyhand run --remote`, or
          `lazyhand remote --url`.
        '';
      };

      tokenSecret = lib.mkOption {
        type = lib.types.nullOr lib.types.str;
        default = null;
        example = "LAZYHAND_DAEMON_TOKEN";
        description = ''
          Secret *name* written to `daemon.auth.bearer.token_secret`, and
          `daemon.auth.methods` is set to `[ "bearer" ]` unless `settings`
          already sets those keys. Use a name such as `LAZYHAND_DAEMON_TOKEN`
          or an `op://` reference. The token value stays out of the Nix store.
          `settings` overrides this convenience value.
        '';
      };
    };

    ide = {
      luaLs.enable = lib.mkEnableOption ''
        linking `~/.config/lazyhand/luarc.json` to
        `{package}/share/lazyhand/luarc.json`
      '';

      neovim.enable = lib.mkEnableOption ''
        a Neovim LuaLS helper at `~/.config/lazyhand/neovim.lua`
        pointing at `{package}/share/lazyhand`
      '';

      vscode.enable = lib.mkEnableOption ''
        JSON Schema associations for `manifest.yaml` and `lazyhand.toml`
        pointing at `{package}/share/lazyhand/schemas`
      '';

      jsonSchemas.enable = lib.mkEnableOption ''
        the same schema associations as `ide.vscode.enable`, written to
        `~/.config/lazyhand/vscode.json`
      '';
    };
  };

  config = lib.mkIf cfg.enable (
    lib.mkMerge [
      {
        assertions = [
          {
            assertion = cfg.remote.tokenSecret == null || !inNixStore cfg.remote.tokenSecret;
            message = ''
              programs.lazyhand.remote.tokenSecret must be a secret name or an
              op:// reference, not a Nix store path ("/nix/store" or "/nix/store/...").
            '';
          }
          {
            assertion = !(cfg.settings ? remote);
            message = ''
              programs.lazyhand.settings.remote is not valid lazyhand.toml.
              Pass the daemon URL as `lazyhand tui --connect`, `lazyhand run --remote`,
              or `lazyhand remote --url`. Set programs.lazyhand.remote.tokenSecret
              for daemon.auth.bearer.token_secret.
            '';
          }
        ];

        # The package installs completions under share/. Home Manager shell
        # modules load those files from the user profile.
        home.packages = [ cfg.package ];

        xdg.configFile."lazyhand/lazyhand.toml".source =
          settingsFormat.generate "lazyhand.toml" settingsValue;
      }
      (lib.mkIf cfg.ide.luaLs.enable {
        xdg.configFile."lazyhand/luarc.json".source = luarc;
      })
      (lib.mkIf cfg.ide.neovim.enable {
        xdg.configFile."lazyhand/neovim.lua".text = ''
          -- dofile(vim.fn.expand("~/.config/lazyhand/neovim.lua"))
          local share = "${share}"
          local library = "${luaLibrary}"
          vim.lsp.config("lua_ls", {
            settings = {
              Lua = {
                workspace = {
                  library = { library },
                },
              },
            },
          })
        '';
      })
      (lib.mkIf schemaAssociations {
        xdg.configFile."lazyhand/vscode.json".text = vscodeJson;
      })
      # optionalAttrs drops a key this Home Manager does not declare.
      # The mkIf condition stays lazy; reading `options` here does not.
      (lib.optionalAttrs vscodeHasProfiles {
        programs.vscode.profiles.default.userSettings = lib.mkIf (
          cfg.ide.vscode.enable && config.programs.vscode.enable
        ) schemaSettings;
      })
      (lib.optionalAttrs (!vscodeHasProfiles && vscodeHasUserSettings) {
        programs.vscode.userSettings = lib.mkIf (
          cfg.ide.vscode.enable && config.programs.vscode.enable
        ) schemaSettings;
      })
    ]
  );
}
