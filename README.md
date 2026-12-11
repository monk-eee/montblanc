<p align="center">
  <img src="assets/montblanc_logo.jpg" alt="Montblanc - the Geneva telemetry bridge" width="480">
</p>

# Montblanc

[![CI](https://github.com/monk-eee/montblanc/actions/workflows/rust.yml/badge.svg?branch=main&event=push)](https://github.com/monk-eee/montblanc/actions/workflows/rust.yml)
[![Release](https://github.com/monk-eee/montblanc/actions/workflows/release.yml/badge.svg?event=push)](https://github.com/monk-eee/montblanc/actions/workflows/release.yml)
[![Release version](https://img.shields.io/github/v/release/monk-eee/montblanc?label=release)](https://github.com/monk-eee/montblanc/releases)
[![GHCR](https://img.shields.io/badge/ghcr.io-monk--eee%2Fmontblanc-blue?logo=docker&logoColor=white)](https://github.com/monk-eee/montblanc/pkgs/container/montblanc)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue)](LICENSE-MIT)

**The local bridge from Geneva to your telemetry stack.**

Montblanc receives the Unix-socket output of
`OpenTelemetry.Exporter.Geneva` and translates it into OTLP/HTTP logs, traces
and metrics. Your .NET service keeps its production Geneva exporter code path;
no telemetry code changes, cloud accounts or certificates.

Named for Geneva's Pont du Mont-Blanc.

```text
.NET service (unchanged)
  | Fluent MessagePack + MDM TLV over Unix sockets
Montblanc
  | OTLP/HTTP protobuf
FSTOP project relay -> Loki / Tempo / Prometheus / Grafana
```

## Status

Initial implementation. The [retained specification](docs/specs/montblanc.md)
is the product target; the [implementation record](docs/implementation.md)
tracks validation and remaining integration work. Source FSTOP declarations
depend on the companion `unix-socket/v1` capability; they are not a staged,
validated pack on current FSTOP.

Geneva's TLV encoding discards some source instrument semantics. Montblanc
does not invent them: scalars become gauges, and histogram bounds describe
the exporter-encoded distribution. See the
[wire-fidelity decision](docs/adr.d/0001-wire-fidelity-and-runtime.md).

## Run locally

Linux or a Linux container is required for the listeners. All runtime
configuration is through environment variables:

```sh
export GENEVA_FLUENT_SOCKET=/tmp/montblanc/mdsd/default_fluent.socket
export GENEVA_MDM_SOCKET=/tmp/montblanc/mdm/mdm_ifx.socket
export OTEL_EXPORTER_OTLP_ENDPOINT=http://127.0.0.1:4318
cargo run --locked
```

Point the existing Geneva exporter connection strings at these sockets.
In containers the default paths match the SDK's conventional paths:

| Variable | Default |
| --- | --- |
| `GENEVA_FLUENT_SOCKET` | `/var/run/mdsd/default_fluent.socket` |
| `GENEVA_MDM_SOCKET` | `/var/etw/mdm_ifx.socket` |
| `GENEVA_ADMIN_ADDR` | `0.0.0.0:18080` |
| `OTEL_EXPORTER_OTLP_ENDPOINT` | `http://lgtm:4318` |
| `GENEVA_STRICT_VALIDATION` | `false` |

```sh
curl --fail http://127.0.0.1:18080/readyz  # ready
curl --fail http://127.0.0.1:18080/stats
montblanc healthcheck
```

Strict validation rejects Geneva limit violations; permissive mode warns.
Hard framing, decompression, nesting, connection and queue bounds always
apply. The bridge exports JSON diagnostics to stderr, not telemetry payloads.
A stalled collector never blocks ingestion on an export request: the bounded
queue drops oldest records and reports the loss in statistics.

## Develop

Rust 1.100 is pinned. One crate; public dependencies; no language runtime
in the production image. Execution uses the same shared arty runtime spine
as Azuifer.

```sh
cargo fmt --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --locked
```

Portable tests cover decoding and mapping. Unix-only tests exercise the
running binary and capture its actual OTLP requests. Production compatibility
is tested with the pinned .NET Geneva exporter **1.21.0**, not inferred from
a healthy port. See the [integration commands](docs/implementation.md#validation).

## Packages & Install

Versioned packages are published from tagged releases (see [CHANGELOG.md](CHANGELOG.md) and [GitHub Releases](https://github.com/monk-eee/montblanc/releases)). No `latest` container tag is published; pin a version tag.

| Channel | Artifact | Platforms & verification |
| --- | --- | --- |
| **Container image (GHCR)** | [`ghcr.io/monk-eee/montblanc:0.1.0`](https://github.com/monk-eee/montblanc/pkgs/container/montblanc) | Multi-arch (`linux/amd64`, `linux/arm64`) non-root distroless image (`< 25 MB` uncompressed) with BuildKit SBOM and signed GitHub build provenance |
| **Startup smoke runner (GHCR)** | [`ghcr.io/monk-eee/montblanc-smoke:0.1.0`](https://github.com/monk-eee/montblanc/pkgs/container/montblanc-smoke) | Multi-arch (`linux/amd64`, `linux/arm64`) Smokey runner bundling `/usr/local/bin/montblanc` for FSTOP startup probes |
| **Static Linux binaries** | [GitHub Releases (`v0.1.0`)](https://github.com/monk-eee/montblanc/releases/tag/v0.1.0) | Static GNU Linux binaries (`x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`), `SHA256SUMS`, Cargo SPDX 2.3 SBOM (`montblanc-0.1.0-cargo.spdx.json`), and signed provenance |
| **`cargo-binstall` (Linux)** | `cargo binstall --git https://github.com/monk-eee/montblanc montblanc` | Installs the matching Linux GitHub Release archive via `[package.metadata.binstall]` in [Cargo.toml](Cargo.toml) |

### Verify a published package

```sh
# Verify the multi-arch GHCR container image provenance
gh attestation verify oci://ghcr.io/monk-eee/montblanc:0.1.0 --repo monk-eee/montblanc

# Verify a downloaded static Linux archive
gh attestation verify montblanc-0.1.0-x86_64-unknown-linux-gnu.tar.gz --repo monk-eee/montblanc
```

## Container

```sh
docker run --rm --read-only --cap-drop ALL \
  --security-opt no-new-privileges:true \
  --tmpfs /var/run/mdsd:rw,mode=0777,size=4m \
  --tmpfs /var/etw:rw,mode=0777,size=4m \
  -p 127.0.0.1:18080:18080 \
  ghcr.io/monk-eee/montblanc:0.1.0
```

Or build from source with `docker build --target runtime -t montblanc:local .`.
This standalone command checks startup only. Service containers need shared
socket-directory volumes and a reachable OTLP collector for telemetry delivery.
The [FSTOP handoff](docs/implementation.md#fstop-handoff-source-only-not-staged)
records the remaining generic socket-wiring and staging requirements.

## License

Available under either [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE).
