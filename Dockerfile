# syntax=docker/dockerfile:1

# Shared runtime image. The two stages below differ only in where the binary
# comes from.
FROM gcr.io/distroless/cc-debian12:nonroot AS runtime-base
# The default config, so `docker run` works without a mount; mount over this
# path to supply your own.
COPY config/rustmine.yaml /config/rustmine.yaml
EXPOSE 7551/udp
EXPOSE 9101/tcp
ENTRYPOINT ["/rustmine"]
CMD ["run", "--config", "/config/rustmine.yaml"]

# Release images: the release workflow builds each architecture natively and
# drops the binaries in dist/, then buildx sets TARGETARCH per platform. Only
# COPY steps run here, so a multi-arch build needs no emulation.
FROM runtime-base AS prebuilt
ARG TARGETARCH
# upload-artifact/download-artifact do not preserve file modes, so the binary
# arrives as 0644 and the image would die with EACCES on exec. Set the mode
# explicitly rather than trusting what the context holds.
COPY --chmod=0755 dist/rustmine-linux-${TARGETARCH} /rustmine

# Local default (`docker build .`, `just docker`): build from source.
FROM rust:1.100-bookworm AS builder
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src ./src
RUN cargo build --release --locked

FROM runtime-base AS runtime
COPY --from=builder /src/target/release/rustmine /rustmine
