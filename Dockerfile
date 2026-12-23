FROM rust:1.100-slim-bookworm AS builder
WORKDIR /src
COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY crates ./crates
RUN cargo build --release --locked --bin helmroomd --bin helmroom

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates git && rm -rf /var/lib/apt/lists/*
RUN useradd -r -u 10001 -m -d /var/lib/helmroom helmroom
COPY --from=builder /src/target/release/helmroomd /usr/local/bin/helmroomd
COPY --from=builder /src/target/release/helmroom /usr/local/bin/helmroom
USER helmroom
WORKDIR /var/lib/helmroom
EXPOSE 7710
ENTRYPOINT ["/usr/local/bin/helmroomd"]
CMD ["serve", "--listen", "0.0.0.0:7710", "--data-dir", "/var/lib/helmroom"]
