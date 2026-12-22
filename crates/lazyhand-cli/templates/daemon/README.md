# Daemon workspace

This project is a minimal workflow with a local daemon configuration. Loopback needs no token.

```bash
lazyhand check && lazyhand test
lazyhand daemon
```

In another terminal, use the workflow name printed by `lazyhand new`:

```bash
lazyhand remote workflows
lazyhand tui --connect http://127.0.0.1:7420
lazyhand run --remote http://127.0.0.1:7420 local/<workflow> --input task="check git status"
```

To listen on another address, set `[daemon].bind` and enable bearer auth in `lazyhand.toml`. `token_secret` names a secret. Store the token itself in the environment, the OS keychain, or `credentials.toml`.

```bash
lazyhand tui --connect http://100.64.0.10:7420 --token LAZYHAND_DAEMON_TOKEN
```
