# ─── Ryo Language — Multi-platform Docker Image ───────────────
#
# This Dockerfile does NOT compile Rust. Binaries are cross-compiled
# on the host via `cross` and staged into dist/{amd64,arm64}/ before
# this build runs. That keeps QEMU entirely out of the Rust hot path.
#
# Build (via Makefile — preferred):
#   make docker-build          # local multi-arch, no push
#   make docker-push           # build + push to registry
#   make release TAG=v1.2.3    # tagged release
#
# Manual single-arch (for debugging):
#   make stage
#   docker build --build-arg TARGETARCH=arm64 -t ryo:arm64-debug .
#
# Run:
#   docker run --rm ryo run /app/examples/basics/hello.ryo
#   docker run --rm -p 8080:8080 ryo run my_server.ryo
#   docker run --rm -p 8080:8080 -v $(pwd)/my_app:/app/src ryo run /app/src/server.ryo
#
# ──────────────────────────────────────────────────────────────

# ── Stage 1: Strip ────────────────────────────────────────────
# Run strip inside Alpine so we're always targeting Linux ELF —
# macOS `strip` only handles Mach-O and will silently corrupt the binary.
FROM alpine:3.21 AS stripper

ARG TARGETARCH
RUN apk add --no-cache binutils

COPY dist/${TARGETARCH}/ryo /ryo
RUN strip /ryo

# ── Stage 2: Minimal runtime ──────────────────────────────────
FROM alpine:3.21

# Reproducible-build metadata. CI sets SOURCE_DATE_EPOCH to the commit's
# author timestamp; local builds fall back to epoch 0.
ARG SOURCE_DATE_EPOCH=0
ENV SOURCE_DATE_EPOCH=${SOURCE_DATE_EPOCH}

# Embed build SHA as an image label (set by CI via --build-arg).
ARG RYO_BUILD_SHA=unknown
LABEL org.opencontainers.image.revision="${RYO_BUILD_SHA}" \
  org.opencontainers.image.source="https://github.com/yourorg/ryo" \
  org.opencontainers.image.title="ryo"

# ca-certificates for HTTPS (reqwest/TLS), tzdata for time zone support
RUN apk add --no-cache ca-certificates tzdata

# Non-root user
RUN addgroup -S ryo && adduser -S ryo -G ryo

WORKDIR /app

# Stripped binary from stage 1
COPY --from=stripper /ryo /usr/local/bin/ryo

# Stdlib, examples
COPY std/      /app/std/
COPY examples/ /app/examples/

# Binary always finds the stdlib
ENV RYO_STDLIB=/app/std

EXPOSE 8080

USER ryo

ENTRYPOINT ["ryo"]
CMD ["--help"]