# NixOS and Home Manager

The flake exports `nixosModules.lazyhand` (`nixosModules.default`) and `homeManagerModules.lazyhand` (`homeManagerModules.default`). The same Home Manager module is also `homeModules.lazyhand`, which is the name Nix's flake schema checks. Package install, completions, man pages, and the `share/lazyhand/` editor assets are described in the [Nix section](reference.md#nix) of the reference.

The repository uses SHA-256 git objects, which the `github:` flake fetcher rejects. Use the archive URL below, or `archive/refs/tags/<tag>.tar.gz` to pin a release. Apply `overlays.default` so `pkgs.lazyhand` is the flake package. Do not follow `inputs.nixpkgs` from this flake if you want the Cachix path.

Secret values never belong in `settings` or anywhere else that Nix copies into `/nix/store`. `lazyhand.toml` may name a secret (`token_secret`, `bot_token_secret`) or use an `op://` reference. The value itself comes from a systemd `EnvironmentFile` or the user environment at runtime.

`pkgs._1password-cli` is unfree. The modules do not add it. Opt in yourself, and set `nixpkgs.config.allowUnfree`, if a harness should call it.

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
                package = pkgs.lazyhand;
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
                    methods = [ "token" ];
                    token_secret = "LAZYHAND_DAEMON_TOKEN";
                  };
                  approvals.telegram.bot_token_secret = "TELEGRAM_BOT_TOKEN";
                  providers.example.api_key.secret = "op://example.1password.com/vault/item/credential";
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

`services.lazyhand.settings` is freeform TOML. The module writes `/etc/lazyhand/lazyhand.toml` and fills `daemon.bind`, `daemon.state_dir`, and `daemon.roots` from `bind`, `stateDir`, and `roots`. The systemd unit runs:

```bash
lazyhand daemon --config /etc/lazyhand/lazyhand.toml
```

`/run/secrets/lazyhand.env` is a systemd `EnvironmentFile`. Keep it outside the Nix store, mode `0400`. Pass the path as a string. A Nix path is coerced with `builtins.toString` so Nix does not copy the file into the store, and a path under `/nix/store` is refused.

```bash
# /run/secrets/lazyhand.env
OP_SERVICE_ACCOUNT_TOKEN=<service-account-token>
TELEGRAM_BOT_TOKEN=<token>
LAZYHAND_DAEMON_TOKEN=<token>
```

The default `bind` is `127.0.0.1:7420`. Listening on anything else, including `0.0.0.0` or `100.64.0.10:7420`, requires `settings.daemon.auth.methods` to be a non-empty list. Loopback (`127.0.0.0/8`, `localhost`, `::1`) does not.

By default the unit uses a dedicated `lazyhand` system user and group, `StateDirectory=lazyhand`, `Restart=on-failure`, `NoNewPrivileges=true`, `PrivateTmp=true`, `ProtectSystem=strict`, and `ProtectHome=read-only`. Root paths and `readWritePaths` are writable. Set `dynamicUser = true` to use a systemd dynamic user with the same `user` and `group` names instead of the static account. A `stateDir` other than `/var/lib/lazyhand` needs the static user so the directory has a stable owner.

## Home Manager

```nix
{
  imports = [ inputs.lazyhand.homeManagerModules.lazyhand ];

  nixpkgs.overlays = [ inputs.lazyhand.overlays.default ];

  programs.lazyhand = {
    enable = true;
    remote = {
      url = "http://100.64.0.10:7420";
      tokenSecret = "LAZYHAND_DAEMON_TOKEN";
    };
    settings.defaults.provider = "ollama";
    ide = {
      luaLs.enable = true;
      neovim.enable = true;
      vscode.enable = true;
    };
  };
}
```

`enable` adds the package to `home.packages` and writes `~/.config/lazyhand/lazyhand.toml`. `remote.url` and `remote.tokenSecret` become `remote.url` and `remote.token_secret`. `tokenSecret` is a name or an `op://` reference such as `op://example.1password.com/vault/item/credential`, not the token. `settings` overrides those convenience keys.

Bash, zsh, and fish completions are installed with the package. Home Manager loads them when `programs.bash`, `programs.zsh`, or `programs.fish` is enabled.

Editor files point at the installed package's `share/lazyhand/` tree. That store path changes with the package, so it does not go stale across upgrades.

| Option | File | Points at |
| --- | --- | --- |
| `ide.luaLs.enable` | `~/.config/lazyhand/luarc.json` | `{package}/share/lazyhand/luarc.json` |
| `ide.neovim.enable` | `~/.config/lazyhand/neovim.lua` | `{package}/share/lazyhand/lua` |
| `ide.vscode.enable` or `ide.jsonSchemas.enable` | `~/.config/lazyhand/vscode.json` | `{package}/share/lazyhand/schemas/` |

Load the Neovim helper with `dofile(vim.fn.expand("~/.config/lazyhand/neovim.lua"))`. `vscode.json` associates `manifest.yaml` with `manifest.schema.json` and `lazyhand.toml` with `lazyhand.toml.schema.json`, and adds the Lua library. When `programs.vscode.enable` is already set, `ide.vscode.enable` merges those associations into `programs.vscode.userSettings`. `ide.jsonSchemas.enable` writes the same JSON file and leaves VS Code settings alone.
