# syntax=docker/dockerfile:1

FROM rust:1.100-bookworm AS builder
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src ./src
RUN cargo build --release --locked

FROM gcr.io/distroless/cc-debian12:nonroot
COPY --from=builder /src/target/release/rustmine /rustmine
EXPOSE 7551/udp
EXPOSE 9101/tcp
ENTRYPOINT ["/rustmine"]
CMD ["run", "--config", "/config/rustmine.yaml"]
