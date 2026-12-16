FROM rust:1.100.1-bookworm@sha256:e8e9a26557403bec5a37ba8b0c3f57ec0992f984ade7dee820071ab418a86b85 AS launcher
RUN rustup target add x86_64-unknown-linux-musl \
 && apt-get update \
 && apt-get install -y --no-install-recommends musl-tools \
 && rm -rf /var/lib/apt/lists/*
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY .cargo .cargo
COPY crates crates
RUN cargo build --release --locked --target x86_64-unknown-linux-musl -p corra-launcher

FROM gcr.io/distroless/static-debian12@sha256:d75cdd72874d4790092fcb1b058493ecf6bb5bf2b2b897045b00ff01d91843f2
COPY --from=launcher /src/target/x86_64-unknown-linux-musl/release/corra-launcher /corra/corra-launcher
ENV CORRA_DATA=/data PORT=8080
EXPOSE 8080
ENTRYPOINT ["/corra/corra-launcher"]
