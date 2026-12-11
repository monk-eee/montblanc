FROM rust:1.100.0-bookworm@sha256:75d26c23c24cc6ea1cdabf0714a6bff8fd7bf3248716043fd7ae86dac7f41b94 AS build
WORKDIR /build
COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY src/ src/
RUN set -eu; \
    target="$(rustc -vV | sed -n 's/^host: //p')"; \
    RUSTFLAGS="-C target-feature=+crt-static" cargo build --locked --release --target "$target"; \
    mkdir -p /out/mdsd /out/etw; \
    cp "target/$target/release/montblanc" /out/montblanc; \
    chmod 0777 /out/mdsd /out/etw

FROM ghcr.io/monk-eee/smokey:0.1.1@sha256:b1c2d5fdb7870f8ea9a268b1c1cbd499b944bec61eb44901634c0c5026e88012 AS smokey-runner
COPY --from=build /out/montblanc /usr/local/bin/montblanc
ENV PATH="/usr/local/bin:/usr/bin:/bin"

FROM mcr.microsoft.com/azurelinux/distroless/base:3.0@sha256:84b96d08965f8a5ecd638076e9dc2e3e11ba306b980a6ab8882dd8110b08170a AS runtime
COPY --from=build /out/montblanc /montblanc
COPY --from=build --chown=65532:65532 /out/mdsd /var/run/mdsd
COPY --from=build --chown=65532:65532 /out/etw /var/etw
USER 65532:65532
EXPOSE 18080
HEALTHCHECK --interval=10s --timeout=5s --start-period=1s --retries=3 CMD ["/montblanc", "healthcheck"]
ENTRYPOINT ["/montblanc"]
