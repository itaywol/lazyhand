{
  lib,
  stdenv,
  fetchurl,
}:

let
  version = "@version@";

  sources = {
    x86_64-linux = {
      url = "https://github.com/itaywol/lazyhand/releases/download/v${version}/lazyhand-v${version}-x86_64-unknown-linux-musl.tar.gz";
      hash = "@sri_linux_amd64@";
    };
    aarch64-linux = {
      url = "https://github.com/itaywol/lazyhand/releases/download/v${version}/lazyhand-v${version}-aarch64-unknown-linux-musl.tar.gz";
      hash = "@sri_linux_arm64@";
    };
    x86_64-darwin = {
      url = "https://github.com/itaywol/lazyhand/releases/download/v${version}/lazyhand-v${version}-x86_64-apple-darwin.tar.gz";
      hash = "@sri_darwin_amd64@";
    };
    aarch64-darwin = {
      url = "https://github.com/itaywol/lazyhand/releases/download/v${version}/lazyhand-v${version}-aarch64-apple-darwin.tar.gz";
      hash = "@sri_darwin_arm64@";
    };
  };

  source =
    sources.${stdenv.hostPlatform.system}
      or (throw "Unsupported platform: ${stdenv.hostPlatform.system}");
in
stdenv.mkDerivation {
  pname = "lazyhand";
  inherit version;

  src = fetchurl {
    inherit (source) url hash;
  };

  sourceRoot = ".";

  installPhase = ''
    runHook preInstall
    install -Dm755 lazyhand $out/bin/lazyhand
    runHook postInstall
  '';

  passthru.category = "Workflow & Project Management";

  meta = {
    description = "Composable, self-evolving agentic workflows powered by an embedded Lua workflow runtime";
    homepage = "https://lazyhand.ai";
    changelog = "https://github.com/itaywol/lazyhand/releases/tag/v${version}";
    license = lib.licenses.asl20;
    sourceProvenance = with lib.sourceTypes; [ binaryNativeCode ];
    maintainers = [ ];
    mainProgram = "lazyhand";
    platforms = [
      "x86_64-linux"
      "aarch64-linux"
      "x86_64-darwin"
      "aarch64-darwin"
    ];
  };
}
