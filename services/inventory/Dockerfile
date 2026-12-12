# syntax=docker/dockerfile:1

FROM rust:1-slim-bookworm AS build
RUN apt-get update -y && \
    apt-get install -y --no-install-recommends pkg-config make g++
WORKDIR /app
ENV SQLX_OFFLINE=true
COPY . .
RUN --mount=type=cache,target=/app/target/ \
    --mount=type=cache,target=/usr/local/cargo/registry/ \
    cargo build --locked --release --package axes-inventory --bin inventory-worker && \
    cp ./target/release/inventory-worker /bin/inventory-worker

FROM debian:bookworm-slim
USER 10001
ENV ENVIRONMENT=production
ENV RUST_LOG="axes_inventory=debug,info"
COPY --from=build /bin/inventory-worker /bin/inventory-worker
CMD ["/bin/inventory-worker"]
