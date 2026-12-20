FROM rust:1.100.1-slim-trixie AS builder

WORKDIR /src

RUN apt-get update \
    && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends gcc g++ libc6-dev \
    && rm -rf /var/lib/apt/lists/*

COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY assets/brand/ascii ./assets/brand/ascii
COPY lua ./lua
COPY schema ./schema

RUN cargo build --release --locked -p lazyhand-cli \
    && strip target/release/lazyhand \
    && install -D -m 0755 target/release/lazyhand /usr/local/bin/lazyhand

FROM debian:trixie-slim

RUN apt-get update \
    && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --gid 10001 lazyhand \
    && useradd --uid 10001 --gid lazyhand --home-dir /home/lazyhand --create-home --shell /usr/sbin/nologin lazyhand \
    && mkdir -p /workspace /home/lazyhand/.config/lazyhand \
    && chown -R lazyhand:lazyhand /workspace /home/lazyhand

COPY --from=builder /usr/local/bin/lazyhand /usr/local/bin/lazyhand
RUN chown root:root /usr/local/bin/lazyhand \
    && chmod 0755 /usr/local/bin/lazyhand

ENV HOME=/home/lazyhand \
    XDG_CONFIG_HOME=/home/lazyhand/.config

WORKDIR /workspace
USER lazyhand

LABEL org.opencontainers.image.title="lazyhand" \
    org.opencontainers.image.description="Composable, self-evolving agentic workflows powered by an embedded Lua harness runtime" \
    org.opencontainers.image.url="https://lazyhand.ai" \
    org.opencontainers.image.source="https://github.com/itaywol/lazyhand" \
    org.opencontainers.image.licenses="Apache-2.0"

ENTRYPOINT ["lazyhand"]
CMD ["--help"]
