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

RUN apk add --no-cache musl-dev pkgconfig openssl-dev openssl-libs-static perl make

WORKDIR /build

# Cache dependency layer — copy manifests first
COPY Cargo.toml Cargo.lock ./
RUN mkdir src && \
  echo 'fn main() {}' > src/main.rs && \
  echo '' > src/lib.rs && \
  cargo build --release 2>/dev/null || true && \
  rm -rf src

# Copy full source and build
COPY src/ src/

# Build the real binary
RUN cargo build --release && \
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
