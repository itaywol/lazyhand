# Parse services.lazyhand.bind and decide whether it is loopback-only.
# Non-loopback listeners require daemon auth. See nix/modules/nixos.nix.
{ lib }:
let
  # Greedy .* backtracks to the last colon before a numeric port.
  splitPort =
    bind:
    let
      matched = builtins.match "^(.*):([0-9]+)$" bind;
    in
    if matched == null then
      null
    else
      {
        hostRaw = builtins.head matched;
        port = lib.toInt (builtins.elemAt matched 1);
      };

  normalizeHost =
    hostRaw:
    if lib.hasPrefix "[" hostRaw && lib.hasSuffix "]" hostRaw then
      lib.substring 1 (lib.stringLength hostRaw - 2) hostRaw
    else
      hostRaw;

  isLoopbackHost =
    host:
    host == "localhost"
    || host == "::1"
    || host == "0:0:0:0:0:0:0:1"
    || builtins.match "127[.]([0-9]+)[.]([0-9]+)[.]([0-9]+)" host != null;
in
{
  parse =
    bind:
    let
      parts = splitPort bind;
    in
    if parts == null then null else parts // { host = normalizeHost parts.hostRaw; };

  isLoopback =
    bind:
    let
      parsed = splitPort bind;
    in
    parsed != null && isLoopbackHost (normalizeHost parsed.hostRaw);

  port =
    bind:
    let
      parsed = splitPort bind;
    in
    if parsed == null then null else parsed.port;
}
