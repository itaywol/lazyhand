#!/bin/sh
# Install a prebuilt lazyhand binary from GitHub Releases.
# Set GITHUB_TOKEN when installing from a private repo or to avoid GitHub API rate limits.
set -eu

repo="itaywol/lazyhand"
install_dir="${LAZYHAND_INSTALL_DIR:-$HOME/.local/bin}"
install_dir="${install_dir%/}"
http_status=
tag=

missing=""
if ! command -v curl >/dev/null 2>&1; then
  missing="${missing} curl"
fi
if ! command -v tar >/dev/null 2>&1; then
  missing="${missing} tar"
fi
if ! command -v sha256sum >/dev/null 2>&1 && ! command -v shasum >/dev/null 2>&1; then
  missing="${missing} sha256sum or shasum"
fi
if [ -n "$missing" ]; then
  echo "lazyhand install requires curl, tar, and sha256sum or shasum." >&2
  echo "missing:${missing}" >&2
  exit 1
fi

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

fail_resolve() {
  _status=$1
  if [ -z "${GITHUB_TOKEN:-}" ] && { [ "$_status" = "401" ] || [ "$_status" = "404" ]; }; then
    echo "could not resolve lazyhand version (HTTP ${_status}). The repository may be private; set GITHUB_TOKEN." >&2
    exit 1
  fi
  if [ "$_status" = "403" ]; then
    echo "could not resolve lazyhand version (HTTP 403 rate limit)." >&2
    exit 1
  fi
  if [ -n "${LAZYHAND_VERSION:-}" ] && [ "$_status" = "404" ]; then
    echo "no release found for ${tag} (HTTP 404)." >&2
    exit 1
  fi
  if [ "$_status" = "000" ]; then
    echo "could not resolve lazyhand version (HTTP 000). Could not reach GitHub." >&2
    exit 1
  fi
  echo "could not resolve lazyhand version (HTTP ${_status})." >&2
  exit 1
}

github_api() {
  _url=$1
  _out=$2
  if [ -n "${GITHUB_TOKEN:-}" ]; then
    http_status=$(curl -sS -o "$_out" -w '%{http_code}' \
      -H "Authorization: Bearer ${GITHUB_TOKEN}" \
      -H "Accept: application/vnd.github+json" \
      -H "User-Agent: lazyhand-install" \
      --retry 3 --retry-delay 1 \
      "$_url") || http_status=000
  else
    http_status=$(curl -sS -o "$_out" -w '%{http_code}' \
      -H "Accept: application/vnd.github+json" \
      -H "User-Agent: lazyhand-install" \
      --retry 3 --retry-delay 1 \
      "$_url") || http_status=000
  fi
}

# Release JSON is compact. Print one TSV row per asset:
# tag, draft, name, api url, browser url.
parse_releases() {
  awk '
function skip_ws() {
  while (g_p <= g_n) {
    c = substr(g_s, g_p, 1)
    if (c != " " && c != "\n" && c != "\r" && c != "\t") return
    g_p++
  }
}
function parse_string(    out, c, esc) {
  g_p++
  out = ""
  esc = 0
  while (g_p <= g_n) {
    c = substr(g_s, g_p, 1)
    g_p++
    if (esc) {
      if (c == "n") out = out "\n"
      else if (c == "r") out = out "\r"
      else if (c == "t") out = out "\t"
      else if (c == "u") { g_p += 4 }
      else out = out c
      esc = 0
      continue
    }
    if (c == "\\") { esc = 1; continue }
    if (c == "\"") return out
    out = out c
  }
  return out
}
function parse_literal(    lit, c) {
  lit = ""
  while (g_p <= g_n) {
    c = substr(g_s, g_p, 1)
    if (c == "," || c == "}" || c == "]" || c == " " || c == "\n" || c == "\r" || c == "\t") break
    lit = lit c
    g_p++
  }
  return lit
}
function read_scalar(    c) {
  skip_ws()
  c = substr(g_s, g_p, 1)
  if (c == "\"") return parse_string()
  return parse_literal()
}
function skip_container(    c, d, instr, esc) {
  d = 0
  instr = 0
  esc = 0
  while (g_p <= g_n) {
    c = substr(g_s, g_p, 1)
    g_p++
    if (instr) {
      if (esc) esc = 0
      else if (c == "\\") esc = 1
      else if (c == "\"") instr = 0
      continue
    }
    if (c == "\"") { instr = 1; continue }
    if (c == "{" || c == "[") d++
    else if (c == "}" || c == "]") {
      d--
      if (d == 0) return
    }
  }
}
function skip_value(    c) {
  skip_ws()
  c = substr(g_s, g_p, 1)
  if (c == "\"") { parse_string(); return }
  if (c == "{" || c == "[") { skip_container(); return }
  parse_literal()
}
function emit_release(    i, draft) {
  if (g_tag == "") return
  draft = g_draft
  if (draft == "") draft = "false"
  if (g_ac == 0) {
    printf "%s\t%s\t\t\t\n", g_tag, draft
    return
  }
  for (i = 1; i <= g_ac; i++) {
    printf "%s\t%s\t%s\t%s\t%s\n", g_tag, draft, g_an[i], g_au[i], g_ab[i]
  }
}
function parse_object(is_release, is_asset,    c, key) {
  g_p++
  if (is_release) {
    g_tag = ""
    g_draft = ""
    g_ac = 0
  }
  if (is_asset) {
    g_asset_name = ""
    g_asset_api = ""
    g_asset_browser = ""
  }
  while (g_p <= g_n) {
    skip_ws()
    c = substr(g_s, g_p, 1)
    if (c == "}") { g_p++; break }
    if (c != "\"") { g_p++; continue }
    key = parse_string()
    skip_ws()
    if (substr(g_s, g_p, 1) == ":") g_p++
    if (is_release && key == "tag_name") g_tag = read_scalar()
    else if (is_release && key == "draft") g_draft = read_scalar()
    else if (is_release && key == "assets") {
      skip_ws()
      if (substr(g_s, g_p, 1) == "[") parse_assets()
      else skip_value()
    } else if (is_asset && key == "name") g_asset_name = read_scalar()
    else if (is_asset && key == "url") g_asset_api = read_scalar()
    else if (is_asset && key == "browser_download_url") g_asset_browser = read_scalar()
    else skip_value()
    skip_ws()
    c = substr(g_s, g_p, 1)
    if (c == ",") { g_p++; continue }
    if (c == "}") { g_p++; break }
  }
  if (is_asset && g_asset_name != "") {
    g_ac++
    g_an[g_ac] = g_asset_name
    g_au[g_ac] = g_asset_api
    g_ab[g_ac] = g_asset_browser
  }
  if (is_release) emit_release()
}
function parse_assets(    c) {
  g_p++
  while (g_p <= g_n) {
    skip_ws()
    c = substr(g_s, g_p, 1)
    if (c == "]") { g_p++; return }
    if (c == "{") parse_object(0, 1)
    else skip_value()
    skip_ws()
    c = substr(g_s, g_p, 1)
    if (c == ",") { g_p++; continue }
    if (c == "]") { g_p++; return }
  }
}
function parse_array(    c) {
  g_p++
  while (g_p <= g_n) {
    skip_ws()
    c = substr(g_s, g_p, 1)
    if (c == "]") { g_p++; return }
    if (c == "{") parse_object(1, 0)
    else skip_value()
    skip_ws()
    c = substr(g_s, g_p, 1)
    if (c == ",") { g_p++; continue }
    if (c == "]") { g_p++; return }
  }
}
function parse_top(    c) {
  skip_ws()
  c = substr(g_s, g_p, 1)
  if (c == "[") parse_array()
  else if (c == "{") parse_object(1, 0)
}
BEGIN { RS = "\034" }
{
  g_s = $0
  g_n = length(g_s)
  g_p = 1
  g_ac = 0
  g_tag = ""
  parse_top()
}
' "$1"
}

download_to() {
  dest=$1
  browser=$2
  api=$3
  label=$4
  if [ -z "$browser" ] && [ -z "$api" ]; then
    echo "missing download URL for ${label}" >&2
    exit 1
  fi
  if [ -z "${GITHUB_TOKEN:-}" ]; then
    if ! curl -fL --retry 3 --retry-delay 1 -sS \
      -H "User-Agent: lazyhand-install" \
      -o "$dest" "$browser"; then
      echo "failed to download ${label}" >&2
      exit 1
    fi
    return
  fi
  # A Bearer token on the browser download URL 404s for private releases.
  if [ -n "$browser" ] && curl -fL --retry 3 --retry-delay 1 -sS \
    -H "Authorization: Bearer ${GITHUB_TOKEN}" \
    -H "User-Agent: lazyhand-install" \
    -o "$dest" "$browser" 2>/dev/null; then
    return
  fi
  rm -f "$dest"
  if [ -z "$api" ]; then
    echo "failed to download ${label}" >&2
    exit 1
  fi
  if ! curl -fL --retry 3 --retry-delay 1 -sS \
    -H "Authorization: Bearer ${GITHUB_TOKEN}" \
    -H "Accept: application/octet-stream" \
    -H "User-Agent: lazyhand-install" \
    -o "$dest" "$api"; then
    echo "failed to download ${label}" >&2
    exit 1
  fi
}

tsv_field() {
  printf '%s\n' "$1" | awk -F '\t' -v col="$2" '{ print $col; exit }'
}

workdir=$(mktemp -d)
trap 'rm -rf "$workdir"' EXIT
release_file="${workdir}/release.json"
tsv="${workdir}/assets.tsv"

if [ -n "${LAZYHAND_VERSION:-}" ]; then
  tag=$LAZYHAND_VERSION
  case "$tag" in
    v*) ;;
    *) tag="v${tag}" ;;
  esac
  github_api "https://api.github.com/repos/${repo}/releases/tags/${tag}" "$release_file"
  if [ "$http_status" != "200" ]; then
    fail_resolve "$http_status"
  fi
  parse_releases "$release_file" > "$tsv"
  json_tag=$(awk -F '\t' 'NR == 1 && $1 != "" { print $1; exit }' "$tsv")
  if [ -n "$json_tag" ]; then
    tag=$json_tag
  fi
else
  github_api "https://api.github.com/repos/${repo}/releases/latest" "$release_file"
  picked=
  if [ "$http_status" = "200" ]; then
    parse_releases "$release_file" > "$tsv"
    picked=$(awk -F '\t' 'NR == 1 && $1 != "" { print $1; exit }' "$tsv")
  elif [ "$http_status" != "404" ]; then
    fail_resolve "$http_status"
  fi
  if [ -z "$picked" ]; then
    github_api "https://api.github.com/repos/${repo}/releases?per_page=30" "$release_file"
    if [ "$http_status" != "200" ]; then
      fail_resolve "$http_status"
    fi
    parse_releases "$release_file" > "$tsv"
    picked=$(awk -F '\t' -v target="$target" '
      $2 == "true" || $3 == "" { next }
      {
        prefix = "lazyhand-" $1 "-" target "."
        if (index($3, prefix) == 1) { print $1; exit }
      }
    ' "$tsv")
    if [ -z "$picked" ]; then
      echo "no releases found." >&2
      exit 1
    fi
    tag=$picked
    echo "No stable release yet; installing prerelease ${tag}"
  else
    tag=$picked
  fi
fi

asset_line=$(awk -F '\t' -v tag="$tag" -v target="$target" '
  $1 == tag && index($3, "lazyhand-" tag "-" target ".") == 1 { print; exit }
' "$tsv")
if [ -z "$asset_line" ]; then
  available=$(awk -F '\t' -v tag="$tag" '
    $1 != tag || $3 == "" { next }
    {
      prefix = "lazyhand-" tag "-"
      if (index($3, prefix) != 1) next
      rest = substr($3, length(prefix) + 1)
      if (match(rest, /\.tar\.gz$/)) print substr(rest, 1, length(rest) - 7)
      else if (match(rest, /\.zip$/)) print substr(rest, 1, length(rest) - 4)
    }
  ' "$tsv" | awk '!seen[$0]++ { items[++n] = $0 } END { for (i = 1; i <= n; i++) { if (i > 1) printf ", "; printf "%s", items[i] } if (n) printf "\n" }')
  echo "no lazyhand asset for ${tag} (target ${target})." >&2
  if [ -n "$available" ]; then
    echo "available targets: ${available}" >&2
  else
    echo "available targets: (none)" >&2
  fi
  exit 1
fi

sums_line=$(awk -F '\t' -v tag="$tag" '$1 == tag && $3 == "SHA256SUMS" { print; exit }' "$tsv")
if [ -z "$sums_line" ]; then
  echo "no SHA256SUMS asset for ${tag}" >&2
  exit 1
fi

asset_name=$(tsv_field "$asset_line" 3)
asset_api=$(tsv_field "$asset_line" 4)
asset_browser=$(tsv_field "$asset_line" 5)
sums_api=$(tsv_field "$sums_line" 4)
sums_browser=$(tsv_field "$sums_line" 5)

download_to "${workdir}/${asset_name}" "$asset_browser" "$asset_api" "$asset_name"
download_to "${workdir}/SHA256SUMS" "$sums_browser" "$sums_api" "SHA256SUMS"

expected=$(awk -v file="$asset_name" '{ sub(/\r$/, "") } $2 == file { print $1; exit }' "${workdir}/SHA256SUMS")
if [ -z "$expected" ]; then
  echo "SHA256SUMS has no entry for ${asset_name}" >&2
  exit 1
fi

if command -v sha256sum >/dev/null 2>&1; then
  actual=$(sha256sum "${workdir}/${asset_name}" | awk '{ print $1 }')
else
  actual=$(shasum -a 256 "${workdir}/${asset_name}" | awk '{ print $1 }')
fi

if [ "$expected" != "$actual" ]; then
  echo "checksum mismatch for ${asset_name}" >&2
  echo "expected ${expected}" >&2
  echo "actual   ${actual}" >&2
  exit 1
fi

tar -xzf "${workdir}/${asset_name}" -C "$workdir"
mkdir -p "$install_dir"
install -m 755 "${workdir}/lazyhand" "${install_dir}/lazyhand"

echo "Installed ${install_dir}/lazyhand"
"${install_dir}/lazyhand" --version

case ":${PATH}:" in
  *":${install_dir}:"*) ;;
  *)
    echo
    echo "Add it to your PATH for this session:"
    echo "  export PATH=\"${install_dir}:\$PATH\""
    shell_name=${SHELL:-}
    shell_name=${shell_name##*/}
    case "$shell_name" in
      zsh)
        echo "To keep it on PATH, add that line to ~/.zshrc"
        ;;
      bash)
        echo "To keep it on PATH, add that line to ~/.bashrc or ~/.bash_profile"
        ;;
      fish)
        echo "To keep it on PATH, run:"
        printf "  fish_add_path '%s'\n" "$install_dir"
        ;;
      *)
        echo "To keep it on PATH, add that line to your shell startup file."
        ;;
    esac
    ;;
esac

echo
echo "Next:"
echo "  lazyhand init"
echo "  lazyhand new my-workflows"
echo "  cd my-workflows"
echo "  lazyhand run \"check git status\""
