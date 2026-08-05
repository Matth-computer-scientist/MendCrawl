# syntax=docker/dockerfile:1

# --- Build stage ---
FROM rust:1-slim-bookworm AS builder
WORKDIR /build

RUN apt-get update && apt-get install -y --no-install-recommends \
    pkg-config libssl-dev ca-certificates \
    && rm -rf /var/lib/apt/lists/*

# Cache dependencies separately from source changes.
COPY Cargo.toml Cargo.lock ./
COPY crates/mendcrawl-core/Cargo.toml crates/mendcrawl-core/Cargo.toml
COPY crates/mendcrawl-heal/Cargo.toml crates/mendcrawl-heal/Cargo.toml
COPY crates/mendcrawl-cli/Cargo.toml crates/mendcrawl-cli/Cargo.toml
RUN mkdir -p crates/mendcrawl-core/src crates/mendcrawl-heal/src crates/mendcrawl-cli/src \
    && echo "fn main() {}" > crates/mendcrawl-cli/src/main.rs \
    && echo "" > crates/mendcrawl-core/src/lib.rs \
    && echo "" > crates/mendcrawl-heal/src/lib.rs \
    && cargo build --release --workspace 2>/dev/null || true

COPY . .
RUN cargo build --release --workspace -p mendcrawl-cli

# --- Runtime stage ---
FROM debian:bookworm-slim AS runtime
RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates libssl3 \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --create-home --shell /usr/sbin/nologin mendcrawl

COPY --from=builder /build/target/release/mendcrawl /usr/local/bin/mendcrawl

USER mendcrawl
WORKDIR /home/mendcrawl

ENTRYPOINT ["mendcrawl"]
CMD ["--help"]
