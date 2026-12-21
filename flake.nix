{
  description = "Composable, self-evolving agentic workflows powered by an embedded Lua harness runtime";

  nixConfig = {
    extra-substituters = [ "https://lazyhand.cachix.org" ];
    extra-trusted-public-keys = [ "lazyhand.cachix.org-1:xgqhV/BSmdtpUrYQERhSBCfZYtOKZVgFyp7XGtkY5+M=" ];
  };

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    nixpkgs-darwin.url = "github:NixOS/nixpkgs/nixpkgs-26.05-darwin";
  };

  outputs =
    {
      self,
      nixpkgs,
      nixpkgs-darwin,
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
          inherit (pkgs) lib;
          lazyhand = pkgs.rustPlatform.buildRustPackage {
            pname = "lazyhand";
            inherit version;

            src = lib.cleanSource ./.;

            cargoLock.lockFile = ./Cargo.lock;

            cargoBuildFlags = [
              "--package"
              "lazyhand-cli"
            ];
            cargoTestFlags = [ "--workspace" ];
            # Times out on exit in the darwin sandbox; ci.yml runs it on macos-15.
            checkFlags = lib.optionals pkgs.stdenv.hostPlatform.isDarwin [
              "--skip=terminal_run_prompts_persists_and_restores_the_screen"
            ];

            nativeBuildInputs = [ pkgs.pkg-config ];
            nativeCheckInputs = [
              pkgs.python3
              pkgs.cacert
            ];
            buildInputs = [ pkgs.aws-lc ];

            preCheck = ''
              export SSL_CERT_FILE="${pkgs.cacert}/etc/ssl/certs/ca-bundle.crt"
            '';

            meta = {
              description = "Composable, self-evolving agentic workflows powered by an embedded Lua harness runtime";
              homepage = "https://lazyhand.ai";
              license = lib.licenses.asl20;
              mainProgram = "lazyhand";
              platforms = systems;
            };
          };
        in
        {
          inherit lazyhand;
          default = lazyhand;
        }
      );

      apps = forAllSystems (system: {
        default = {
          type = "app";
          program = nixpkgs.lib.getExe self.packages.${system}.lazyhand;
          meta.description = "Composable, self-evolving agentic workflows powered by an embedded Lua harness runtime";
        };
      });

      overlays.default = final: _prev: {
        lazyhand = self.packages.${final.system}.lazyhand;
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
            ++ pkgs.lib.optional (pkgs.lib.meta.availableOn pkgs.stdenv.hostPlatform pkgs.cargo-deny)
              pkgs.cargo-deny;
          };
        }
      );
    };
}
