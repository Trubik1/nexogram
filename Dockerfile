FROM rust:1-slim-bookworm AS builder

WORKDIR /app
RUN apt-get update && apt-get install -y --no-install-recommends pkg-config libssl-dev && rm -rf /var/lib/apt/lists/*

ENV CARGO_BUILD_JOBS=2

COPY Cargo.toml Cargo.lock ./
COPY crates ./crates

RUN cargo build --release -p gram-sync-server

FROM debian:bookworm-slim AS runtime
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates libssl3 && rm -rf /var/lib/apt/lists/*
WORKDIR /data

COPY --from=builder /app/target/release/gram-sync-server /usr/local/bin/gram-sync-server

ENV BIND_ADDR=0.0.0.0:8080
ENV DATABASE_URL=sqlite:///data/gram_sync.db?mode=rwc
ENV TG_SESSION_PATH=/data/gram_watcher.session
EXPOSE 8080

CMD ["gram-sync-server"]
