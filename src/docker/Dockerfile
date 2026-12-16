# Build stage. trove-core compiles a small C file, which needs a C compiler and the headers of the C library.
FROM rust:1.96-alpine AS builder

RUN apk add --no-cache musl-dev gcc

WORKDIR /app

COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY contract ./contract

RUN cargo build --release --locked -p trove-cli

# Runtime stage
FROM alpine:3.19

RUN addgroup -g 1000 -S trove && \
    adduser -u 1000 -S trove -G trove && \
    install -d -m 0700 -o trove -g trove /var/lib/trove

COPY --from=builder /app/target/release/trove-server /app/target/release/trove-cli /usr/local/bin/

USER trove

EXPOSE 6379

ENTRYPOINT ["trove-server"]
