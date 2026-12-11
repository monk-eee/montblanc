<p align="center">
  <img src="assets/montblanc_logo.jpg" alt="Montblanc - the Geneva telemetry bridge" width="480">
</p>

# Montblanc

[![CI](https://github.com/monk-eee/montblanc/actions/workflows/rust.yml/badge.svg?branch=main&event=push)](https://github.com/monk-eee/montblanc/actions/workflows/rust.yml)
[![Release](https://github.com/monk-eee/montblanc/actions/workflows/release.yml/badge.svg?event=push)](https://github.com/monk-eee/montblanc/actions/workflows/release.yml)
[![Release version](https://img.shields.io/github/v/release/monk-eee/montblanc?label=release)](https://github.com/monk-eee/montblanc/releases)
[![GHCR](https://img.shields.io/badge/ghcr.io-monk--eee%2Fmontblanc-blue?logo=docker&logoColor=white)](https://github.com/monk-eee/montblanc/pkgs/container/montblanc)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue)](LICENSE-MIT)

**Keep your production Geneva telemetry path locally—send it straight to Grafana, Loki, Tempo, and Prometheus.**

If you run `.NET` services with `OpenTelemetry.Exporter.Geneva`, local dev usually forces a bad trade: either you `#if DEBUG` swap in an OTLP exporter (so your local telemetry code stops matching production), or you run blind with zero local logs, traces, and metrics.

Montblanc sits on the exact same two Linux Unix sockets Geneva writes to (`/var/run/mdsd/default_fluent.socket` and `/var/etw/mdm_ifx.socket`), decodes Fluentd MessagePack and MDM Event 70 binary TLV, and exports standard OTLP/HTTP protobuf to your local collector. Zero C# telemetry changes, no cloud Geneva accounts, no certs, and no Windows ETW emulation.

Named after Geneva's *Pont du Mont-Blanc*—because it's literally a Geneva bridge.

[Quickstart](#quickstart) | [How it works](#how-it-works) | [Use with FSTOP](#use-with-fstop) | [Packages & verify](#packages--verify) | [Wire fidelity](#what-geneva-loses-on-the-wire) | [Develop](#develop) | [Contributing](#contributing)

---

## Quickstart

### Run the container

Montblanc ships as a ~11 MB non-root distroless image (`65532:65532`, no shell, no `curl`). To smoke-check it standalone with hardened container flags:

```sh
docker run --rm --read-only --cap-drop ALL \
  --security-opt no-new-privileges:true \
  --tmpfs /var/run/mdsd:rw,mode=0777,size=4m \
  --tmpfs /var/etw:rw,mode=0777,size=4m \
  -e OTEL_EXPORTER_OTLP_ENDPOINT=http://host.docker.internal:4318 \
  -p 127.0.0.1:18080:18080 \
  ghcr.io/monk-eee/montblanc:0.1.0
```

In real use, share the `/var/run/mdsd` and `/var/etw` tmpfs volumes between Montblanc and your `.NET` service container, and point `OTEL_EXPORTER_OTLP_ENDPOINT` at your local OTLP collector (for example `http://lgtm:4318`).

### Run natively on Linux

```sh
export GENEVA_FLUENT_SOCKET=/tmp/montblanc/mdsd/default_fluent.socket
export GENEVA_MDM_SOCKET=/tmp/montblanc/mdm/mdm_ifx.socket
export OTEL_EXPORTER_OTLP_ENDPOINT=http://127.0.0.1:4318
montblanc
```

Check health and live counters anytime:

```sh
curl --fail http://127.0.0.1:18080/readyz   # ready
curl --fail http://127.0.0.1:18080/stats    # JSON counters + last_error
montblanc healthcheck                       # checks /proc/net/unix sockets + /readyz
```

---

## How it works

```text
.NET service (unchanged OpenTelemetry.Exporter.Geneva)
  ├── Logs & Traces  ──► unix:/var/run/mdsd/default_fluent.socket  (Fluentd Forward MsgPack)
  └── Metrics        ──► unix:/var/etw/mdm_ifx.socket              (MDM Event 70 binary TLV)
                                  │
                             Montblanc
                 (static Rust, ~5 MiB RSS, <90 ms boot)
                                  │ OTLP/HTTP protobuf
                                  ▼
         Local OTLP collector / FSTOP relay -> Loki, Tempo, Prometheus, Grafana
```

- **Logs & traces (`mdsd` socket):** Reads incremental Fluentd Forward MessagePack frames—including Forward arrays, packed binary/string entries, and gzip (including concatenated gzip members). Maps `Span` records (or records with `env_dt_traceId` + `env_dt_spanId` + `startTime`) to `/v1/traces`, and everything else (including `OpenTelemetry.Audit.Geneva`) to `/v1/logs`, preserving `cloud.role`, trace correlation, status, links/events when present, and structured Part C attributes.
- **Metrics (`mdm_ifx` socket):** Decodes Geneva's little-endian Event 70 TLV frames, Windows `FILETIME` timestamps, keys-then-values dimension arrays, integer/double scalars, quantized histograms, and exemplars, exporting to `/v1/metrics`.
- **Backpressure that won't wedge your app:** Ingestion feeds a bounded drop-oldest queue (1,024 records / 4 MiB encoded-size cap) flushed every 500 ms or 512 records over independent per-signal HTTP requests with finite timeouts. If your collector dies or stalls, Montblanc drops oldest records, increments `dropped_frames`, and records `last_error`—it never blocks your service's exporter thread.
- **Debugging in 2 seconds with `/stats`:** If signals aren't showing up in Grafana, hit `GET /stats`. You'll see right away whether `logs_received`/`traces_received`/`metrics_received` stayed at `0` (exporter never connected), `decode_errors` ticked up (bad wire input or strict mode violation), or `dropped_frames` + `last_error` grew (collector rejected or timed out).

### Configuration

Environment variables only—no config files, no secrets:

| Variable | Default | Notes |
| --- | --- | --- |
| `GENEVA_FLUENT_SOCKET` | `/var/run/mdsd/default_fluent.socket` | Logs & traces UDS (`chmod 0666` on bind) |
| `GENEVA_MDM_SOCKET` | `/var/etw/mdm_ifx.socket` | Metrics UDS (`chmod 0666` on bind) |
| `GENEVA_ADMIN_ADDR` | `0.0.0.0:18080` | Serves `/readyz` and `/stats` |
| `OTEL_EXPORTER_OTLP_ENDPOINT` | `http://lgtm:4318` | Credential-free HTTP OTLP collector |
| `GENEVA_STRICT_VALIDATION` | `false` | `true` rejects Geneva soft limits; `false` logs warnings |

Hard safety bounds (256 KiB max frame/decompression, depth 32, 32 concurrent socket clients, 5 s partial-frame timeout, 64 KiB collector response cap) are always on regardless of `GENEVA_STRICT_VALIDATION`. `montblanc healthcheck` verifies both configured sockets are actively listening stream sockets in `/proc/net/unix` and that `GET /readyz` returns `ready`.

---

## Use with FSTOP

Montblanc includes a declarative FSTOP source pack in [fstop/pack.yaml](fstop/pack.yaml) (`id: montblanc`) and a portable Smokey suite in [smokey/suite.yaml](smokey/suite.yaml). The source pack passes `fstop pack check fstop --json` with zero warnings against FSTOP's `unix-socket/v1` capability.

A `.NET` service pack imports `montblanc`, wires its `mdsd` and `mdm` requirements, and sets non-secret Geneva metric toggles in `configEnv` without changing a line of C#:

```yaml
requires: [azure-blob-table/v1, init-job/v1, unix-socket/v1, config-env/v1, contracts/v1]
imports:
  - {pack: montblanc, version: "0.1.0", as: geneva}
wiring:
  - {consumer: my-api, requires: geneva-logs,    provider: geneva.geneva-bridge}
  - {consumer: my-api, requires: geneva-metrics, provider: geneva.geneva-bridge}
```

See the [specification](docs/specs/montblanc.md) and [implementation record](docs/implementation.md#fstop-handoff-declarative-source-pack) for the full pack layout and FSTOP staging details.

---

## Packages & Verify

Tagged releases publish versioned artifacts (see [CHANGELOG.md](CHANGELOG.md) and [GitHub Releases](https://github.com/monk-eee/montblanc/releases)). No `latest` container tag is published—pin a version.

| Channel | Artifact | Platforms & provenance |
| --- | --- | --- |
| **Production container (GHCR)** | [`ghcr.io/monk-eee/montblanc:0.1.0`](https://github.com/monk-eee/montblanc/pkgs/container/montblanc) | Multi-arch (`linux/amd64`, `linux/arm64`) non-root distroless (`~11 MB` uncompressed), BuildKit SBOM + signed provenance |
| **Smokey runner (GHCR)** | [`ghcr.io/monk-eee/montblanc-smoke:0.1.0`](https://github.com/monk-eee/montblanc/pkgs/container/montblanc-smoke) | Multi-arch (`linux/amd64`, `linux/arm64`) Smokey `0.1.1` image bundling `/usr/local/bin/montblanc` |
| **Static Linux archives** | [GitHub Releases (`v0.1.0`)](https://github.com/monk-eee/montblanc/releases/tag/v0.1.0) | Static GNU binaries (`x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`), `SHA256SUMS`, Cargo SPDX 2.3 SBOM |
| **`cargo-binstall` (Linux)** | `cargo binstall --git https://github.com/monk-eee/montblanc montblanc` | Pulls the matching GitHub Release tarball without compiling from source |

Verify provenance before trusting a downloaded image or binary:

```sh
gh attestation verify oci://ghcr.io/monk-eee/montblanc:0.1.0 --repo monk-eee/montblanc
gh attestation verify montblanc-0.1.0-x86_64-unknown-linux-gnu.tar.gz --repo monk-eee/montblanc
```

---

## What Geneva loses on the wire

Geneva's binary MDM format discards some OpenTelemetry metadata before bytes ever hit the socket. Rather than guess or invent fake semantics, Montblanc keeps what's actually there:

- **Scalar metrics become OTLP gauges.** Double gauges, counters, and up-down counters share the same TLV scalar encoding—instrument kind and temporality aren't on the wire.
- **Histograms keep exporter-encoded bounds.** Geneva quantizes bucket values and drops empty buckets, so original explicit boundaries can't be reconstructed. Montblanc emits the encoded distribution with an empty infinity bucket and tags it `geneva.histogram.bounds=exporter-encoded`.
- **Missing `Activity.Events` stay absent.** The upstream Geneva trace exporter doesn't serialize `Activity.Events`; Montblanc maps events if present on the wire, and doesn't fabricate them when they aren't.

Compatibility is verified in CI against the real, pinned **`OpenTelemetry.Exporter.Geneva` 1.21.0** NuGet package over real Linux Unix sockets—not just synthetic fixtures. Measured release footprint on Linux: **29–87 ms startup**, **~5 MiB RSS**, and **11 MB uncompressed image**. Full details live in [ADR 0001](docs/adr.d/0001-wire-fidelity-and-runtime.md) and [docs/implementation.md](docs/implementation.md).

---

## Develop

Single Rust crate, edition 2024, Rust `1.100.0` pinned, `#![forbid(unsafe_code)]`. Execution runs on [`azuniverse-runtime`](https://crates.io/crates/azuniverse-runtime) (`arty` across available cores, monitor disabled, Tokio as reactor only)—the same runtime spine used by [Azuifer](https://github.com/monk-eee/azuifer).

```sh
cargo fmt --check
cargo clippy --locked --all-targets --all-features -- -D warnings
cargo test --locked
python3 -m unittest discover -s packaging -p "test_*.py"
```

To run the real `.NET` Geneva exporter round-trip test on Linux (requires the .NET 10 SDK):

```sh
dotnet publish tests/dotnet/GenevaProbe.csproj \
  --runtime linux-x64 --self-contained true --configuration Release \
  --output target/dotnet-probe -p:RestoreLockedMode=true

MONTBLANC_DOTNET_PROBE="$PWD/target/dotnet-probe/GenevaProbe" \
  cargo test --locked --features dotnet-tests --test bridge -- --test-threads=1
```

Build the distroless image locally:

```sh
docker build --target runtime -t montblanc:local .
```

---

## Contributing

Bug reports—especially real wire edge cases from `.NET` services running different `OpenTelemetry.Exporter.Geneva` versions—and focused PRs are welcome.

- **How to contribute:** [CONTRIBUTING.md](CONTRIBUTING.md)
- **Security & vulnerability reporting:** [SECURITY.md](SECURITY.md)
- **Changelog:** [CHANGELOG.md](CHANGELOG.md)
- **Contributors:** [GitHub contributor graph](https://github.com/monk-eee/montblanc/graphs/contributors)
- **Architecture & specs:** [Specification](docs/specs/montblanc.md) · [Implementation record](docs/implementation.md) · [ADR 0001](docs/adr.d/0001-wire-fidelity-and-runtime.md)

## License

Dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option.
