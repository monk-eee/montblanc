# Changelog

User-facing highlights and upgrade notes for Montblanc.
Releases use [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

[Unreleased]: https://github.com/monk-eee/montblanc/compare/v0.1.0...HEAD
[v0.1.0]: https://github.com/monk-eee/montblanc/releases/tag/v0.1.0

## [Unreleased]

<!-- Before tagging, create ## [vX.Y.Z] with 3-5 plain-language lines covering
what's new, what's fixed, and upgrade notes. Keep this Unreleased template. -->

## [v0.1.0]

What's new: Initial release of Montblanc, a lightweight Rust bridge that receives Linux Unix-socket telemetry from unchanged `OpenTelemetry.Exporter.Geneva` services and exports OTLP/HTTP protobuf logs, traces, and metrics. Ships static Linux binaries (`x86_64`, `aarch64`), a multi-arch distroless container image (`ghcr.io/monk-eee/montblanc:0.1.0`, under 25 MB uncompressed), and a Smokey startup-probe runner image (`ghcr.io/monk-eee/montblanc-smoke:0.1.0`).
Compatibility: Verified against the pinned .NET `OpenTelemetry.Exporter.Geneva` **1.21.0** exporter for correlated logs, spans, scalar metrics, and histograms. Geneva's MDM wire format discards scalar instrument kind/temporality and original explicit histogram bounds; Montblanc exports scalars as gauges and labels exporter-encoded histogram distributions (`geneva.histogram.bounds=exporter-encoded`) instead of fabricating missing semantics.
Known limits: Linux Unix sockets only (no Windows ETW or Geneva cloud ingestion). Source FSTOP pack declarations under `fstop/` remain drafts pending companion `unix-socket/v1` and `configEnv` support in FSTOP core.

### Details

- **Fluent Forward ingress (`mdsd` UDS):** Incremental MessagePack framing with Forward arrays, packed binary/string entries, and gzip payloads (including concatenated gzip members). Maps Geneva logs (including `OpenTelemetry.Audit.Geneva`), trace correlation, `.NET` `ActivityKind` spans, status, links/events when present on the wire, cloud role resource fields, and structured Part C attributes.
- **MDM ingress (`mdm_ifx` UDS):** Little-endian Event 70 TLV framing, Windows FILETIME conversion, keys-then-values dimension arrays, integer/double scalars, exporter-encoded histograms, and exemplars. Strict mode (`GENEVA_STRICT_VALIDATION=true`) rejects Geneva soft limits; permissive mode logs warnings while keeping hard framing, decompression, nesting, concurrency, and queue bounds enforced.
- **Runtime & backpressure:** Built on `azuniverse-runtime` (`arty` across available cores, monitor disabled, Tokio as reactor only). Bounded drop-oldest queue (1,024 records / 4 MiB protobuf encoded-size budget), independent per-signal OTLP/HTTP protobuf export with finite timeouts and partial-success accounting, `/readyz` and `/stats` admin endpoints, `healthcheck` and synthetic `probe` subcommands, safe stale-socket recovery, and graceful `SIGTERM` draining.
- **Distribution & provenance:** Signed GitHub build provenance attestations cover the static Linux archives, Cargo SPDX 2.3 SBOM, `SHA256SUMS`, and both multi-arch GHCR container images.
