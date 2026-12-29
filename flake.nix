{
  description = "Composable, self-evolving agentic workflows powered by an embedded Lua workflow runtime";

  nixConfig = {
    extra-substituters = [ "https://lazyhand.cachix.org" ];
    extra-trusted-public-keys = [ "lazyhand.cachix.org-1:xgqhV/BSmdtpUrYQERhSBCfZYtOKZVgFyp7XGtkY5+M=" ];
  };

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    nixpkgs-darwin.url = "github:NixOS/nixpkgs/nixpkgs-26.05-darwin";
    crane.url = "github:ipetkov/crane";
  };

  outputs =
    {
      self,
      nixpkgs,
      nixpkgs-darwin,
      crane,
    }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
        "aarch64-darwin"
        "x86_64-darwin"
      ];
      forAllSystems = nixpkgs.lib.genAttrs systems;
      pkgsFor =
        system:
        if system == "x86_64-darwin" then
          nixpkgs-darwin.legacyPackages.${system}
        else
          nixpkgs.legacyPackages.${system};
      version = (builtins.fromTOML (builtins.readFile ./Cargo.toml)).workspace.package.version;
    in
    {
      packages = forAllSystems (
        system:
        let
          pkgs = pkgsFor system;
          inherit (pkgs) lib stdenv;
          craneLib = crane.mkLib pkgs;

          # Cargo/Rust sources plus every non-Rust asset read by include_str! or
          # postInstall. Editing docs/, README, nix/, or .github/ must
          # not bust the Rust derivation hashes.
          src = lib.fileset.toSource {
            root = ./.;
            fileset = lib.fileset.unions [
              ./Cargo.toml
              ./Cargo.lock
              ./rust-toolchain.toml
              ./crates
              ./assets
              ./docs/man
            ];
          };

          commonArgs = {
            inherit src version;
            pname = "lazyhand";
            strictDeps = true;

            nativeBuildInputs = [
              pkgs.pkg-config
              pkgs.installShellFiles
            ];
            buildInputs = [ pkgs.aws-lc ];

            # Git dep (teloxide) must vendor offline during the Nix build.
            # Crane keys outputHashes by the Cargo.lock `source` URL.
            outputHashes = {
              "git+https://github.com/teloxide/teloxide?rev=85a3a62bcd5c893d20ded768f6a0e0205e16f6d9#85a3a62bcd5c893d20ded768f6a0e0205e16f6d9" =
                "sha256-gb96ovQJHA7DSuaTUnzcKb/HxJNpAHauxf60TfB8eFw=";
            };
          };

          # Default-feature deps cover both `lazyhand` and `lazyhand-managed`
          # (managed is default minus `setup` / cliclack).
          cargoArtifacts = craneLib.buildDepsOnly (
            commonArgs
            // {
              cargoExtraArgs = "--locked --package lazyhand-cli";
              doCheck = false;
            }
          );

          # Callers select Cargo features with:
          #   lazyhand.override { buildNoDefaultFeatures = true; buildFeatures = [ "lua54" ]; }
          # The same parameters cover later sets such as minimal and daemon builds.
          lazyhand = lib.makeOverridable (
            {
              buildNoDefaultFeatures ? false,
              buildFeatures ? [ ],
            }:
            let
              enabledFeatures = lib.optionals (!buildNoDefaultFeatures) [ "lua55" ] ++ buildFeatures;
              luaRuntimeVersion =
                if lib.elem "lua54" enabledFeatures && !(lib.elem "lua55" enabledFeatures) then
                  "Lua 5.4"
                else
                  "Lua 5.5";
              luaRuntimeVersionJson = builtins.toJSON luaRuntimeVersion;
              featureArgs =
                lib.optionalString buildNoDefaultFeatures " --no-default-features"
                + lib.optionalString (buildFeatures != [ ]) (
                  " --features " + lib.concatStringsSep "," buildFeatures
                );
            in
            craneLib.buildPackage (
              commonArgs
              // {
                inherit cargoArtifacts;
                nativeBuildInputs = commonArgs.nativeBuildInputs ++ lib.optional stdenv.isLinux pkgs.makeWrapper;
                cargoExtraArgs = "--locked --package lazyhand-cli" + featureArgs;
                # Unit tests run in ci.yml with rust-cache; keep Nix focused on
                # packaging and the package-contents / module checks.
                doCheck = false;

                postInstall =
                  ''
                    installManPage docs/man/lazyhand.1 docs/man/lazyhand-lua.7

                    mkdir -p \
                      "$out/share/lazyhand/lua/lazyhand" \
                      "$out/share/lazyhand/schemas"
                    install -m 644 assets/lua/lazyhand.d.lua "$out/share/lazyhand/lua/lazyhand.d.lua"
                    install -m 644 assets/lua/lazyhand/test.lua "$out/share/lazyhand/lua/lazyhand/test.lua"
                    install -m 644 assets/schema/manifest.schema.json "$out/share/lazyhand/schemas/manifest.schema.json"
                    install -m 644 assets/schema/lazyhand.toml.schema.json "$out/share/lazyhand/schemas/lazyhand.toml.schema.json"

                    cat > "$out/share/lazyhand/luarc.json" <<EOF
                    {
                      "Lua.runtime.version": ${luaRuntimeVersionJson},
                      "Lua.workspace.library": [
                        "$out/share/lazyhand/lua"
                      ]
                    }
                    EOF
                  ''
                  + lib.optionalString (stdenv.buildPlatform.canExecute stdenv.hostPlatform) ''
                    installShellCompletion --cmd lazyhand \
                      --bash <($out/bin/lazyhand completions bash) \
                      --zsh <($out/bin/lazyhand completions zsh) \
                      --fish <($out/bin/lazyhand completions fish)
                  '';

                postFixup = lib.optionalString stdenv.isLinux ''
                  wrapProgram "$out/bin/lazyhand" --prefix PATH : ${lib.makeBinPath [ pkgs.bubblewrap ]}
                '';

                meta = {
                  description = "Composable, self-evolving agentic workflows powered by an embedded Lua workflow runtime";
                  homepage = "https://lazyhand.ai";
                  license = lib.licenses.asl20;
                  mainProgram = "lazyhand";
                  platforms = systems;
                };
              }
            )
          ) { };
          lazyhand-managed = lazyhand.override {
            buildNoDefaultFeatures = true;
            buildFeatures = [
              "lua55"
              "tui"
              "repl"
              "daemon"
              "remote"
              "telegram"
              "onepassword"
            ];
          };
        in
        {
          inherit lazyhand lazyhand-managed;
          default = lazyhand;
        }
      );

      checks = forAllSystems (
        system:
        let
          pkgs = pkgsFor system;
          inherit (pkgs) stdenv lib;
          lazyhand = self.packages.${system}.lazyhand;
          lazyhand-managed = self.packages.${system}.lazyhand-managed;
          canExecute = stdenv.buildPlatform.canExecute stdenv.hostPlatform;
          moduleChecks = import ./nix/checks.nix {
            inherit
              self
              pkgs
              lib
              system
              ;
            nixpkgs = if system == "x86_64-darwin" then nixpkgs-darwin else nixpkgs;
          };
          packageContents =
            name: pkg: extra:
            pkgs.runCommand name {
              nativeBuildInputs = [ pkgs.jq ];
              inherit canExecute;
            } ''
              set -euo pipefail
              pkg="${pkg}"

              require_file() {
                local path
                for path in "$@"; do
                  if [[ -s "$path" ]]; then
                    return 0
                  fi
                done
                echo "missing non-empty file, tried: $*" >&2
                exit 1
              }

              if [[ ! -e "$pkg/bin/lazyhand" ]]; then
                echo "missing $pkg/bin/lazyhand" >&2
                exit 1
              fi

              # Completions and executing the binary require a host the builder can run.
              if [[ "''${canExecute:-}" == 1 ]]; then
                test -x "$pkg/bin/lazyhand"
                "$pkg/bin/lazyhand" --version >/dev/null
                require_file "$pkg/share/bash-completion/completions/lazyhand.bash"
                require_file "$pkg/share/zsh/site-functions/_lazyhand"
                require_file "$pkg/share/fish/vendor_completions.d/lazyhand.fish"
                grep -q lazyhand "$pkg/share/bash-completion/completions/lazyhand.bash"
                grep -q lazyhand "$pkg/share/zsh/site-functions/_lazyhand"
                grep -q lazyhand "$pkg/share/fish/vendor_completions.d/lazyhand.fish"
                ${extra}
              fi

              require_file \
                "$pkg/share/man/man1/lazyhand.1.gz" \
                "$pkg/share/man/man1/lazyhand.1"
              require_file \
                "$pkg/share/man/man7/lazyhand-lua.7.gz" \
                "$pkg/share/man/man7/lazyhand-lua.7"

              require_file "$pkg/share/lazyhand/lua/lazyhand.d.lua"
              require_file "$pkg/share/lazyhand/lua/lazyhand/test.lua"
              require_file "$pkg/share/lazyhand/schemas/manifest.schema.json"
              require_file "$pkg/share/lazyhand/schemas/lazyhand.toml.schema.json"
              require_file "$pkg/share/lazyhand/luarc.json"

              jq -e . "$pkg/share/lazyhand/schemas/manifest.schema.json" >/dev/null
              jq -e . "$pkg/share/lazyhand/schemas/lazyhand.toml.schema.json" >/dev/null
              jq -e \
                --arg version "Lua 5.5" \
                --arg library "$pkg/share/lazyhand/lua" \
                '
                  .["Lua.runtime.version"] == $version
                  and .["Lua.workspace.library"] == [$library]
                ' \
                "$pkg/share/lazyhand/luarc.json" >/dev/null

              touch "$out"
            '';
        in
        moduleChecks
        // {
          package-contents = packageContents "lazyhand-package-contents" lazyhand ''
            "$pkg/bin/lazyhand" setup --help >/dev/null
            "$pkg/bin/lazyhand" init --help >/dev/null
          '';
          managed-package-contents =
            packageContents "lazyhand-managed-package-contents" lazyhand-managed
              ''
                help="$("$pkg/bin/lazyhand" --help)"
                if printf '%s\n' "$help" | grep -E '^[[:space:]]+(setup|init)[[:space:]]'; then
                  echo "managed package still lists setup or init" >&2
                  exit 1
                fi
                printf '%s\n' "$help" | grep -E '^[[:space:]]+new[[:space:]]'
                printf '%s\n' "$help" | grep -E '^[[:space:]]+daemon[[:space:]]'
                printf '%s\n' "$help" | grep -E '^[[:space:]]+tui[[:space:]]'
                if "$pkg/bin/lazyhand" setup --flag >/dev/null 2>setup.err; then
                  echo "managed package still runs setup" >&2
                  exit 1
                fi
                grep -q 'setup is not included in this build' setup.err
                if "$pkg/bin/lazyhand" init --flag >/dev/null 2>init.err; then
                  echo "managed package still runs init" >&2
                  exit 1
                fi
                grep -q 'init is not included in this build' init.err
                "$pkg/bin/lazyhand" new --help >/dev/null
              '';
        }
      );

      apps = forAllSystems (system: {
        default = {
          type = "app";
          program = nixpkgs.lib.getExe self.packages.${system}.lazyhand;
          meta.description = "Composable, self-evolving agentic workflows powered by an embedded Lua workflow runtime";
        };
      });

      nixosModules = {
        lazyhand =
          { pkgs, lib, ... }:
          {
            imports = [ ./nix/modules/nixos.nix ];
            services.lazyhand.package =
              lib.mkDefault
                self.packages.${pkgs.stdenv.hostPlatform.system}.lazyhand-managed;
          };
        default = self.nixosModules.lazyhand;
      };

      homeManagerModules = {
        lazyhand =
          { pkgs, lib, ... }:
          {
            imports = [ ./nix/modules/hm-module.nix ];
            programs.lazyhand.package =
              lib.mkDefault
                self.packages.${pkgs.stdenv.hostPlatform.system}.lazyhand-managed;
          };
        default = self.homeManagerModules.lazyhand;
      };

      # Nix's flake schema checks `homeModules`. Home Manager also accepts
      # `homeManagerModules`, which is what the docs tell users to import.
      homeModules = self.homeManagerModules;

      overlays.default = final: _prev: {
        lazyhand = self.packages.${final.system}.lazyhand;
        lazyhand-managed = self.packages.${final.system}.lazyhand-managed;
      };

      devShells = forAllSystems (
        system:
        let
          pkgs = pkgsFor system;
        in
        {
          default = pkgs.mkShell {
            packages = [
              pkgs.cargo
              pkgs.rustc
              pkgs.rustfmt
              pkgs.clippy
              pkgs.pkg-config
            ]
            ++ pkgs.lib.optional pkgs.stdenv.isLinux pkgs.bubblewrap
            ++ pkgs.lib.optional (pkgs.lib.meta.availableOn pkgs.stdenv.hostPlatform pkgs.cargo-deny)
              pkgs.cargo-deny;
          };
        }
      );
    };
}
