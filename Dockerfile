# syntax=docker/dockerfile:1

################################################################################
# Create a stage for building the application.

ARG APP_NAME=axes
FROM rust:1-slim-bookworm AS build
RUN apt-get update -y && \
    apt-get install -y --no-install-recommends pkg-config make g++

ARG APP_NAME
WORKDIR /app

ENV SQLX_OFFLINE=true

COPY . .

RUN --mount=type=cache,target=/app/target/ \
    --mount=type=cache,target=/usr/local/cargo/registry/ \
    cargo build --release --bins && \
    cp ./target/release/$APP_NAME /bin/${APP_NAME} && \
    cp ./target/release/inventory-worker /bin/inventory-worker && \
    cp ./target/release/orders-worker /bin/orders-worker

FROM debian:bookworm-slim AS final

COPY --from=build /bin/axes /bin/inventory-worker /bin/orders-worker /bin/
RUN mkdir /settings

USER 10001

ENV ENVIRONMENT=production
ENV RUST_LOG="axes=debug,info"
ENV AXES_HTTP_ADDR="0.0.0.0:7878"
ENV AXES_GRPC_ADDR="0.0.0.0:50051"

EXPOSE 7878 50051

CMD ["/bin/axes"]
