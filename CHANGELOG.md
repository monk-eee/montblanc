# Changelog

User-facing highlights and upgrade notes for Montblanc.
Releases use [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

[Unreleased]: https://github.com/monk-eee/montblanc/compare/v0.1.2...HEAD
[v0.1.2]: https://github.com/monk-eee/montblanc/releases/tag/v0.1.2
[v0.1.1]: https://github.com/monk-eee/montblanc/releases/tag/v0.1.1
[v0.1.0]: https://github.com/monk-eee/montblanc/releases/tag/v0.1.0

## [Unreleased]

<!-- Before tagging, create ## [vX.Y.Z] with 3-5 plain-language lines covering
what's new, what's fixed, and upgrade notes. Keep this Unreleased template. -->

## [v0.1.2]

What's fixed: Geneva MDM histograms with unsorted or duplicate truncated `u64` bucket bounds (for example ASP.NET Core sub-second `http.server.request.duration` buckets from `.NET` `OpenTelemetry.Exporter.Geneva`) are now merged and sorted into strictly increasing OTLP explicit bounds instead of dropping the histogram every flush cycle.
Attribute fidelity: MessagePack timestamp (`Ext(-1)`) and Fluent EventTime (`Ext(0)`) record attributes on Geneva logs and spans now decode to RFC3339 strings instead of failing with `unsupported attribute extension`.
FSTOP pack: Declared `imageHealthcheck: true` on `fstop/components/geneva-bridge.yaml` so FSTOP uses Montblanc's embedded distroless `/montblanc healthcheck` probe.
Upgrade notes: Drop-in upgrade from `v0.1.1`; no environment variable or wire protocol changes.

### Details

- Merged and sorted sparse MDM TLV 12 `(u64, u32)` bucket pairs in `src/mdm.rs` via `BTreeMap<u64, u64>` while preserving strict total-count validation and overflow checks.
- Decoded `Value::Ext(-1 | 0, _)` timestamps in `src/mapping.rs` into RFC3339 strings while continuing to reject unknown extension types.
- Added unit tests in `tests/protocol.rs` covering unsorted/duplicate histogram bounds and MessagePack/Fluent timestamp extension attributes, and enabled `imageHealthcheck: true` in `fstop/components/geneva-bridge.yaml`.

## [v0.1.1]

What's new: `montblanc healthcheck` now verifies on Linux that both `GENEVA_FLUENT_SOCKET` and `GENEVA_MDM_SOCKET` are actively listening stream sockets in `/proc/net/unix` in addition to checking `GET /readyz`, keeping the production container strictly distroless (no `/bin/sh`, no `curl`, ~11 MB uncompressed).
FSTOP onboarding: The declarative source pack in `fstop/pack.yaml` now uses `id: montblanc` with an `http-cases/v1` readiness case set (`fstop/cases/ready.yaml`) and passes `fstop pack check fstop --json` with zero warnings against FSTOP's `unix-socket/v1` capability.
Docs & governance: Rewrote `README.md` with clear quickstart, `/stats` troubleshooting, FSTOP wiring, and wire-fidelity guidance, and added `CONTRIBUTING.md` and `SECURITY.md`.
Upgrade notes: Drop-in upgrade from `v0.1.0`; no environment variable or wire protocol changes.

### Details

- Added portable `/proc/net/unix` listener parsing (`probe::proc_net_unix_has_listener`) supporting `/var/run` and `/run` aliasing, rejecting non-listening connected sockets (`St=03`), datagram sockets (`Type=0002`), and stale/missing socket files.
- Added built-binary Linux integration tests verifying `montblanc healthcheck` passes for live bound sockets and fails closed for stale unbound or missing sockets even while `/readyz` returns `200`.
- Aligned `fstop/` (`id: montblanc`, `http-cases/v1`, `cases/ready.yaml`, scenario-free Smokey `quick-probe` discovery) and `smokey/suite.yaml` tags (`quick-probe` for HTTP checks, `wire` for local UDS round-trip probe).

## [v0.1.0]

What's new: Initial release of Montblanc, a lightweight Rust bridge that receives Linux Unix-socket telemetry from unchanged `OpenTelemetry.Exporter.Geneva` services and exports OTLP/HTTP protobuf logs, traces, and metrics. Ships static Linux binaries (`x86_64`, `aarch64`), a multi-arch distroless container image (`ghcr.io/monk-eee/montblanc:0.1.0`, under 25 MB uncompressed), and a Smokey startup-probe runner image (`ghcr.io/monk-eee/montblanc-smoke:0.1.0`).
Compatibility: Verified against the pinned .NET `OpenTelemetry.Exporter.Geneva` **1.21.0** exporter for correlated logs, spans, scalar metrics, and histograms. Geneva's MDM wire format discards scalar instrument kind/temporality and original explicit histogram bounds; Montblanc exports scalars as gauges and labels exporter-encoded histogram distributions (`geneva.histogram.bounds=exporter-encoded`) instead of fabricating missing semantics.
Known limits: Linux Unix sockets only (no Windows ETW or Geneva cloud ingestion). Source FSTOP pack declarations under `fstop/` remain drafts pending companion `unix-socket/v1` and `configEnv` support in FSTOP core.

### Details

- **Fluent Forward ingress (`mdsd` UDS):** Incremental MessagePack framing with Forward arrays, packed binary/string entries, and gzip payloads (including concatenated gzip members). Maps Geneva logs (including `OpenTelemetry.Audit.Geneva`), trace correlation, `.NET` `ActivityKind` spans, status, links/events when present on the wire, cloud role resource fields, and structured Part C attributes.
- **MDM ingress (`mdm_ifx` UDS):** Little-endian Event 70 TLV framing, Windows FILETIME conversion, keys-then-values dimension arrays, integer/double scalars, exporter-encoded histograms, and exemplars. Strict mode (`GENEVA_STRICT_VALIDATION=true`) rejects Geneva soft limits; permissive mode logs warnings while keeping hard framing, decompression, nesting, concurrency, and queue bounds enforced.
- **Runtime & backpressure:** Built on `azuniverse-runtime` (`arty` across available cores, monitor disabled, Tokio as reactor only). Bounded drop-oldest queue (1,024 records / 4 MiB protobuf encoded-size budget), independent per-signal OTLP/HTTP protobuf export with finite timeouts and partial-success accounting, `/readyz` and `/stats` admin endpoints, `healthcheck` and synthetic `probe` subcommands, safe stale-socket recovery, and graceful `SIGTERM` draining.
- **Distribution & provenance:** Signed GitHub build provenance attestations cover the static Linux archives, Cargo SPDX 2.3 SBOM, `SHA256SUMS`, and both multi-arch GHCR container images.
