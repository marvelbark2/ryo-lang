# ─── Ryo Language — Multi-stage Docker Build ──────────────────
#
# Produces a minimal image (~30MB compressed) with:
#   • statically-linked ryo binary (musl)
#   • std/ library files
#
# Build:
#   docker build -t ryo .
#
# Run a script:
#   docker run --rm ryo run /app/examples/basics/hello.ryo
#
# Run a server:
#   docker run --rm -p 8080:8080 ryo run my_server.ryo
#
# Mount your .ryo files:
#   docker run --rm -p 8080:8080 -v $(pwd)/my_app:/app/src ryo run /app/src/server.ryo
#
# ──────────────────────────────────────────────────────────────

# ── Stage 1: Build ────────────────────────────────────────────
FROM rust:1.93-alpine AS builder

# Reproducible-build input (roadmap #82). CI sets this to the commit's
# author timestamp; standalone `docker build` falls back to the Unix
# epoch (0) so every local build is identical.
ARG SOURCE_DATE_EPOCH=0
ENV SOURCE_DATE_EPOCH=${SOURCE_DATE_EPOCH}

RUN apk add --no-cache musl-dev pkgconfig openssl-dev openssl-libs-static perl make git

WORKDIR /build

# Cache dependency layer — copy manifests first
COPY Cargo.toml Cargo.lock ./
RUN mkdir src && \
  echo 'fn main() {}' > src/main.rs && \
  echo '' > src/lib.rs && \
  cargo build --release --locked 2>/dev/null || true && \
  rm -rf src

# Copy build.rs + source. `.git` is in .dockerignore, so build.rs's SHA
# lookup will fall back to "unknown" unless the caller passes RYO_BUILD_SHA
# via --build-arg (CI does this from the GitHub Actions context).
ARG RYO_BUILD_SHA=unknown
ENV RYO_BUILD_SHA_OVERRIDE=${RYO_BUILD_SHA}
COPY build.rs ./
COPY src/ src/
COPY benches/ benches/
COPY fuzz/ fuzz/

# Build the real binary — --locked keeps Cargo.lock pinned so the output
# is bit-for-bit reproducible across machines that share SOURCE_DATE_EPOCH.
RUN cargo build --release --locked && \
  strip /build/target/release/ryo

# ── Stage 2: Minimal runtime ─────────────────────────────────
FROM alpine:3.21

# ca-certificates for HTTPS (reqwest/TLS), sqlite libs already bundled
RUN apk add --no-cache ca-certificates tzdata

# Non-root user
RUN addgroup -S ryo && adduser -S ryo -G ryo

WORKDIR /app

# Copy binary
COPY --from=builder /build/target/release/ryo /usr/local/bin/ryo

# Copy stdlib
COPY std/ /app/std/

# Copy examples (useful for quick testing)
COPY examples/ /app/examples/

# Set stdlib path so the binary always finds it
ENV RYO_STDLIB=/app/std

# Default port for ryo servers
EXPOSE 8080

USER ryo

ENTRYPOINT ["ryo"]
CMD ["--help"]
