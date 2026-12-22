# Daemon workspace

This project is a minimal harness with a local daemon configuration. Loopback needs no token.

```bash
lazyhand check && lazyhand test
lazyhand daemon
```

In another terminal, use the harness name printed by `lazyhand new`:

```bash
lazyhand remote harnesses
lazyhand tui --connect http://127.0.0.1:7420
lazyhand run --remote http://127.0.0.1:7420 local/<harness> --input task="check git status"
```

To listen on another address, set `[daemon].bind` and enable bearer auth in `lazyhand.toml`. `token_secret` names a secret. Store the token itself in the environment, the OS keychain, or `credentials.toml`.

```bash
lazyhand tui --connect http://100.64.0.10:7420 --token LAZYHAND_DAEMON_TOKEN
```
