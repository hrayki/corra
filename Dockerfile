FROM rust:1-bookworm AS launcher
RUN rustup target add x86_64-unknown-linux-musl \
 && apt-get update \
 && apt-get install -y --no-install-recommends musl-tools \
 && rm -rf /var/lib/apt/lists/*
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY .cargo .cargo
COPY crates crates
RUN cargo build --release --locked --target x86_64-unknown-linux-musl -p corra-launcher

FROM gcr.io/distroless/static-debian12
COPY --from=launcher /src/target/x86_64-unknown-linux-musl/release/corra-launcher /corra/corra-launcher
ENV CORRA_DATA=/data PORT=8080
EXPOSE 8080
ENTRYPOINT ["/corra/corra-launcher"]
