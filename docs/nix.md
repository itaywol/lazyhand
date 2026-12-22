# NixOS and Home Manager

The flake exports `nixosModules.lazyhand` (`nixosModules.default`) and `homeManagerModules.lazyhand` (`homeManagerModules.default`). The same Home Manager module is also `homeModules.lazyhand`, which is the name Nix's flake schema checks. Package install, completions, man pages, and the `share/lazyhand/` editor assets are described in the [Nix section](reference.md#nix) of the reference.

`packages.<system>.lazyhand` (also `packages.<system>.default`) is the full CLI, including host-modifying `lazyhand setup` and `lazyhand init`. Standalone installs (`nix profile add`, `nix run`) use that package. `packages.<system>.lazyhand-managed` is the same runtime, daemon, TUI, REPL, remote client, Telegram, and 1Password build without the `setup` Cargo feature. NixOS and Home Manager write `lazyhand.toml` and editor files themselves, so those modules default `package` to `lazyhand-managed`. `lazyhand new` still scaffolds a project. Override `package` if a host should keep `setup` and `init`.

The repository uses SHA-256 git objects, which the `github:` flake fetcher rejects. Use the archive URL below, or `archive/refs/tags/<tag>.tar.gz` to pin a release. Apply `overlays.default` so `pkgs.lazyhand` is the full CLI and `pkgs.lazyhand-managed` is the setup-free build. Do not follow `inputs.nixpkgs` from this flake if you want the Cachix path.

Secret values never belong in `settings` or anywhere else that Nix copies into `/nix/store`. `lazyhand.toml` names a secret (`daemon.auth.bearer.token_secret`, or a provider `api_key.secret`) or uses an `op://` reference. The value itself comes from a systemd `EnvironmentFile` or the user environment at runtime.

`pkgs._1password-cli` is unfree. The modules do not add it. Opt in yourself, and set `nixpkgs.config.allowUnfree`, if a workflow should call it.

## NixOS

```nix
{
  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    lazyhand.url = "https://github.com/itaywol/lazyhand/archive/main.tar.gz";
  };

  outputs =
    { nixpkgs, lazyhand, ... }:
    {
      nixosConfigurations.nixos-host = nixpkgs.lib.nixosSystem {
        system = "x86_64-linux";
        modules = [
          lazyhand.nixosModules.lazyhand
          (
            { pkgs, ... }:
            {
              nixpkgs.overlays = [ lazyhand.overlays.default ];
              services.lazyhand = {
                enable = true;
                bind = "100.64.0.10:7420";
                openFirewall = true;
                environmentFile = "/run/secrets/lazyhand.env";
                roots = [
                  {
                    id = "workspace";
                    path = "/var/lib/lazyhand/workspace";
                  }
                ];
                settings = {
                  daemon.auth = {
                    methods = [ "bearer" ];
                    bearer.token_secret = "LAZYHAND_DAEMON_TOKEN";
                  };
                  providers.example = {
                    kind = "openai_compat";
                    api_key.secret = "op://example.1password.com/vault/item/credential";
                  };
                };
                # extraPackages = [ pkgs._1password-cli ];
              };
            }
          )
        ];
      };
    };
}
```

Importing `nixosModules.lazyhand` sets `services.lazyhand.package` to `lazyhand-managed` unless you override it. `services.lazyhand.settings` is freeform TOML. The module writes `/etc/lazyhand/lazyhand.toml` and fills `daemon.bind`, `daemon.state_dir`, and `daemon.roots` from `bind`, `stateDir`, and `roots`. Bearer auth uses `methods = [ "bearer" ]` and `daemon.auth.bearer.token_secret`. The secret name is not a field of `daemon.auth` itself.

The unit needs a `lazyhand` package that provides the `daemon` subcommand. It runs:

```bash
lazyhand daemon --config /etc/lazyhand/lazyhand.toml
```

`/run/secrets/lazyhand.env` is a systemd `EnvironmentFile`. Keep it outside the Nix store, mode `0400`. Pass an absolute string path. `/nix/store` and any path under `/nix/store/` are refused.

```bash
# /run/secrets/lazyhand.env
OP_SERVICE_ACCOUNT_TOKEN=<service-account-token>
TELEGRAM_BOT_TOKEN=<token>
LAZYHAND_DAEMON_TOKEN=<token>
```

The default `bind` is `127.0.0.1:7420`. Listening on anything else, including `0.0.0.0` or `100.64.0.10:7420`, requires `settings.daemon.auth.methods` to be a non-empty list. The built-in method is `"bearer"`, which also requires `settings.daemon.auth.bearer.token_secret`. Loopback (`127.0.0.0/8`, `localhost`, `::1`) does not require a method.

By default the unit uses a dedicated `lazyhand` system user and group, `StateDirectory=lazyhand`, `Restart=on-failure`, `NoNewPrivileges=true`, `PrivateTmp=true`, `ProtectSystem=strict`, and `ProtectHome=read-only`. Root paths and `readWritePaths` are writable. A root directory that does not exist is created by a privileged `ExecStartPre` helper before the daemon starts, so a missing path such as `/var/lib/lazyhand/workspace` does not fail with status `226/NAMESPACE`. Each root is added to `ReadWritePaths` with a `-` prefix and quotes, so systemd can spawn that helper while the directory is still missing, and so a path with spaces stays one entry. The helper fails the unit if it cannot create the root. The new directory is owned so the daemon can write to it. With `dynamicUser`, a root inside the state directory is created under `/var/lib/private` through the state-directory symlink, and takes that directory's owner. A root that already exists keeps its owner and mode. Set `dynamicUser = true` to use a systemd dynamic user with the same `user` and `group` names instead of the static account. A `stateDir` other than `/var/lib/lazyhand` needs the static user so the directory has a stable owner, and `StateDirectory=lazyhand` is omitted so systemd does not also create `/var/lib/lazyhand`.

## Home Manager

```nix
{
  imports = [ inputs.lazyhand.homeManagerModules.lazyhand ];

  nixpkgs.overlays = [ inputs.lazyhand.overlays.default ];

  programs.lazyhand = {
    enable = true;
    remote.tokenSecret = "LAZYHAND_DAEMON_TOKEN";
    settings.defaults.provider = "ollama";
    ide = {
      luaLs.enable = true;
      vscode.enable = true;
    };
  };
}
```

Importing `homeManagerModules.lazyhand` sets `programs.lazyhand.package` to `lazyhand-managed` unless you override it. `enable` adds the package to `home.packages` and writes `~/.config/lazyhand/lazyhand.toml`. Host setup belongs in the Home Manager configuration, so this package omits `lazyhand setup` and `lazyhand init`. `lazyhand new` still creates a project. `remote.tokenSecret` becomes `daemon.auth.bearer.token_secret` and sets `daemon.auth.methods` to `[ "bearer" ]` unless `settings` already sets those keys. It is a secret name such as `LAZYHAND_DAEMON_TOKEN`, or an `op://` reference such as `op://example.1password.com/vault/item/credential`, not the token.

The client has no `[remote]` table. Pass the daemon URL on the command line:

```bash
lazyhand tui --connect http://100.64.0.10:7420 --token LAZYHAND_DAEMON_TOKEN
lazyhand run --remote http://100.64.0.10:7420 <workflow> --input note=hello
lazyhand remote --url http://100.64.0.10:7420 health
```

`--token` selects the secret name. When it is omitted, the client reads `[daemon.auth.bearer].token_secret` from the discovered `lazyhand.toml`, then `LAZYHAND_DAEMON_TOKEN`. `settings` overrides `remote.tokenSecret`.

Bash, zsh, and fish completions are installed with the package. Home Manager loads them when `programs.bash`, `programs.zsh`, or `programs.fish` is enabled.

Editor files point at the installed package's `share/lazyhand/` tree. That store path changes with the package, so it does not go stale across upgrades.

| Option | File | Points at |
| --- | --- | --- |
| `ide.luaLs.enable` | `~/.config/lazyhand/luarc.json` | `{package}/share/lazyhand/luarc.json` |
| `ide.vscode.enable` | `~/.config/lazyhand/vscode.json` | `{package}/share/lazyhand/schemas/` |

`vscode.json` associates `manifest.yaml` with `manifest.schema.json` and `lazyhand.toml` with `lazyhand.toml.schema.json`, and adds the Lua library. When `programs.vscode.enable` is already set, `ide.vscode.enable` merges those associations into `programs.vscode.profiles.default.userSettings`. On a Home Manager that still only has `programs.vscode.userSettings`, that older option is used instead.
