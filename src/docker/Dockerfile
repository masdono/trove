# Build stage
FROM rust:1.78-alpine AS builder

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
RUN mkdir -p crates/redis-cli/src/bin && \
    echo "fn main() {}" > crates/redis-cli/src/bin/server.rs && \
    echo "fn main() {}" > crates/redis-cli/src/bin/cli.rs && \
    cargo build --release --workspace --bin redis-server 2>/dev/null || true

# Copy actual source
COPY crates/redis-cli/src ./crates/redis-cli/src

# Build the server
RUN cargo build --release --bin redis-server

# Runtime stage
FROM alpine:3.19

# Install runtime dependencies
RUN apk add --no-cache \
    ca-certificates \
    libpq \
    openssl \
    tzdata

# Create non-root user
RUN addgroup -g 1000 -S redis && \
    adduser -u 1000 -S redis -G redis

WORKDIR /app

# Copy binary
COPY --from=builder /app/target/release/redis-server /usr/local/bin/redis-server

# Create data directory
RUN mkdir -p /data && chown -R redis:redis /data

USER redis

EXPOSE 6379 8080 9090

ENTRYPOINT ["redis-server"]
CMD ["start"]