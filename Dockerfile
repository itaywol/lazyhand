FROM alpine:3.21

ARG TARGETARCH

RUN apk add --no-cache ca-certificates git bash curl

COPY ${TARGETARCH}/lazyhand /usr/local/bin/lazyhand
RUN chmod 0755 /usr/local/bin/lazyhand

WORKDIR /workspace

LABEL org.opencontainers.image.source="https://github.com/itaywol/lazyhand" \
    org.opencontainers.image.licenses="Apache-2.0" \
    org.opencontainers.image.description="Composable, self-evolving agentic workflows powered by an embedded Lua harness runtime"

ENTRYPOINT ["lazyhand"]
CMD ["--help"]
