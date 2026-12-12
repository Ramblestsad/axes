# syntax=docker/dockerfile:1

FROM rust:1-slim-bookworm AS build
RUN apt-get update -y && \
    apt-get install -y --no-install-recommends pkg-config make g++
WORKDIR /app
ENV SQLX_OFFLINE=true
COPY . .
RUN --mount=type=cache,target=/app/target/ \
    --mount=type=cache,target=/usr/local/cargo/registry/ \
    cargo build --locked --release --package axes-api --bin axes-api && \
    cp ./target/release/axes-api /bin/axes-api

FROM debian:bookworm-slim
USER 10001
ENV ENVIRONMENT=production
ENV RUST_LOG="axes_api=debug,info"
ENV AXES_HTTP_ADDR="0.0.0.0:7878"
ENV AXES_GRPC_ADDR="0.0.0.0:50051"
COPY --from=build /bin/axes-api /bin/axes-api
EXPOSE 7878 50051
CMD ["/bin/axes-api"]
