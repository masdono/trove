# Build stage
FROM rust:1.96-alpine AS builder

# Install build dependencies
RUN apk add --no-cache \
    musl-dev \
    openssl-dev \
    pkgconfig \
    protoc \
    postgresql-dev

WORKDIR /app

# Copy workspace
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates

# Build dependencies first (for caching)
RUN mkdir -p crates/trove-cli/src/bin && \
    echo "fn main() {}" > crates/trove-cli/src/bin/server.rs && \
    echo "fn main() {}" > crates/trove-cli/src/bin/cli.rs && \
    cargo build --release --workspace --bin trove-server 2>/dev/null || true

# Copy actual source
COPY crates/trove-cli/src ./crates/trove-cli/src

# Build the server
RUN cargo build --release --bin trove-server

# Runtime stage
FROM alpine:3.19

# Install runtime dependencies
RUN apk add --no-cache \
    ca-certificates \
    libpq \
    openssl \
    tzdata

# Create non-root user
RUN addgroup -g 1000 -S trove && \
    adduser -u 1000 -S trove -G trove

WORKDIR /app

# Copy binary
COPY --from=builder /app/target/release/trove-server /usr/local/bin/trove-server

# Create data directory
RUN mkdir -p /data && chown -R trove:trove /data

USER trove

EXPOSE 6379 8080 9090

ENTRYPOINT ["trove-server"]
CMD ["start"]