#!/bin/sh
# Install a prebuilt lazyhand binary from GitHub Releases.
# While this repository is private, set GITHUB_TOKEN to a token that can read releases.
set -eu

repo="itaywol/lazyhand"
install_dir="${LAZYHAND_INSTALL_DIR:-$HOME/.local/bin}"

curl_gh() {
  if [ -n "${GITHUB_TOKEN:-}" ]; then
    curl -fsSL -H "Authorization: Bearer ${GITHUB_TOKEN}" -H "Accept: application/vnd.github+json" -H "User-Agent: lazyhand-install" "$1"
  else
    curl -fsSL -H "Accept: application/vnd.github+json" -H "User-Agent: lazyhand-install" "$1"
  fi
}

curl_file() {
  if [ -n "${GITHUB_TOKEN:-}" ]; then
    curl -fL --retry 3 -H "Authorization: Bearer ${GITHUB_TOKEN}" -H "User-Agent: lazyhand-install" -o "$1" "$2"
  else
    curl -fL --retry 3 -H "User-Agent: lazyhand-install" -o "$1" "$2"
  fi
}

uname_s=$(uname -s)
uname_m=$(uname -m)

case "$uname_s" in
  Linux) sys="unknown-linux-musl" ;;
  Darwin) sys="apple-darwin" ;;
  MINGW* | MSYS* | CYGWIN*)
    echo "On Windows, run install.ps1" >&2
    exit 1
    ;;
  *)
    echo "unsupported OS: ${uname_s}" >&2
    exit 1
    ;;
esac

case "$uname_m" in
  x86_64 | amd64) cpu="x86_64" ;;
  aarch64 | arm64) cpu="aarch64" ;;
  *)
    echo "unsupported architecture: ${uname_m}" >&2
    exit 1
    ;;
esac

target="${cpu}-${sys}"

if [ -n "${LAZYHAND_VERSION:-}" ]; then
  tag=$LAZYHAND_VERSION
  case "$tag" in
    v*) ;;
    *) tag="v${tag}" ;;
  esac
else
  if ! meta=$(curl_gh "https://api.github.com/repos/${repo}/releases/latest"); then
    echo "could not find the latest release. If the repository is private, set GITHUB_TOKEN." >&2
    exit 1
  fi
  tag=$(printf '%s\n' "$meta" | sed -n 's/^[[:space:]]*"tag_name":[[:space:]]*"\([^"]*\)".*/\1/p' | head -n 1)
  if [ -z "$tag" ]; then
    echo "could not find the latest release. If the repository is private, set GITHUB_TOKEN." >&2
    exit 1
  fi
fi

asset="lazyhand-${tag}-${target}.tar.gz"
base="https://github.com/${repo}/releases/download/${tag}"
workdir=$(mktemp -d)
trap 'rm -rf "$workdir"' EXIT

curl_file "${workdir}/${asset}" "${base}/${asset}"
curl_file "${workdir}/SHA256SUMS" "${base}/SHA256SUMS"

expected=$(awk -v file="$asset" '$2 == file { print $1; exit }' "${workdir}/SHA256SUMS")
if [ -z "$expected" ]; then
  echo "SHA256SUMS has no entry for ${asset}" >&2
  exit 1
fi

if command -v sha256sum >/dev/null 2>&1; then
  actual=$(sha256sum "${workdir}/${asset}" | awk '{ print $1 }')
else
  actual=$(shasum -a 256 "${workdir}/${asset}" | awk '{ print $1 }')
fi

if [ "$expected" != "$actual" ]; then
  echo "checksum mismatch for ${asset}" >&2
  echo "expected ${expected}" >&2
  echo "actual   ${actual}" >&2
  exit 1
fi

tar -xzf "${workdir}/${asset}" -C "$workdir"
mkdir -p "$install_dir"
install -m 755 "${workdir}/lazyhand" "${install_dir}/lazyhand"

echo "Installed ${install_dir}/lazyhand"
"${install_dir}/lazyhand" --version

case ":${PATH}:" in
  *":${install_dir}:"*) ;;
  *)
    echo
    echo "Add it to your PATH:"
    echo "  export PATH=\"${install_dir}:\$PATH\""
    ;;
esac

echo
echo "lazyhand init my-workflows && cd my-workflows && lazyhand run"
