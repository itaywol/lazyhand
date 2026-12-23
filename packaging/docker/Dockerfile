FROM debian:trixie-slim

ARG TARGETARCH

RUN apt-get update \
    && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --gid 10001 lazyhand \
    && useradd --uid 10001 --gid lazyhand --home-dir /home/lazyhand --create-home --shell /usr/sbin/nologin lazyhand \
    && mkdir -p /workspace /home/lazyhand/.config/lazyhand \
    && chown -R lazyhand:lazyhand /workspace /home/lazyhand

COPY ${TARGETARCH}/lazyhand /usr/local/bin/lazyhand
RUN chown root:root /usr/local/bin/lazyhand \
    && chmod 0755 /usr/local/bin/lazyhand

ENV HOME=/home/lazyhand \
    XDG_CONFIG_HOME=/home/lazyhand/.config

WORKDIR /workspace
USER lazyhand

LABEL org.opencontainers.image.title="lazyhand" \
    org.opencontainers.image.description="Composable, self-evolving agentic workflows powered by an embedded Lua workflow runtime" \
    org.opencontainers.image.url="https://lazyhand.ai" \
    org.opencontainers.image.source="https://github.com/itaywol/lazyhand" \
    org.opencontainers.image.licenses="Apache-2.0"

ENTRYPOINT ["lazyhand"]
CMD ["--help"]
