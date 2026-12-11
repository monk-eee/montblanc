# ADR 0001: wire fidelity and a small shared runtime

Status: accepted.

## Decision

Use a single Rust crate with separate Fluent, MDM, mapping, queue, export and
server modules. Reuse `azuniverse-runtime = 0.2.1`, as Azuifer does, rather than
forking its arty boot/spawn/server adapters. Production tasks run on arty
workers across available cores; Tokio provides socket/timer readiness only.
The runtime monitor is disabled. OTLP/HTTP uses generated protobuf types and
`application/x-protobuf`, not a second hand-maintained OTLP schema.

The bridge is Linux-only at runtime, but parsing/mapping/queue tests remain
portable. The container uses a GNU static binary and UID/GID 65532. The shared runtime's
Seismograph 0.6 dependency calls glibc `backtrace`, so musl does not compile.
Use native GNU linking with `-C target-feature=+crt-static` and an explicit
target, rather than vendoring or silently patching the runtime.

## Protocol authority and information loss

The public .NET exporter at commit
`c07ebc94c42dda69ad83029a771112fc45508ef1` is the initial protocol reference:
[MessagePack trace serializer](https://github.com/open-telemetry/opentelemetry-dotnet-contrib/blob/c07ebc94c42dda69ad83029a771112fc45508ef1/src/OpenTelemetry.Exporter.Geneva/Internal/MsgPack/MsgPackTraceExporter.cs)
and [TLV metric serializer](https://github.com/open-telemetry/opentelemetry-dotnet-contrib/blob/c07ebc94c42dda69ad83029a771112fc45508ef1/src/OpenTelemetry.Exporter.Geneva/Metrics/TlvMetricExporter.cs).
No upstream implementation is vendored.

- Geneva MessagePack timestamps are standard extension -1, including 96-bit
  timestamps. .NET `ActivityKind` values are zero-based; OTLP kinds are one-based.
- MDM's little-endian event 70 contains byte-type/u16-length/value fields.
  Dimensions are a count, **all keys, then all values**, not interleaved pairs.
  Metric timestamps are Windows FILETIME (100 ns since 1601).
- TLV 5/6 scalar values do not carry the source meter kind or temporality:
  double gauges, counters and up/down counters share an encoding. Export
  scalars as gauges rather than inventing counter semantics.
- Histogram TLV 8/12 contains quantized unsigned values and nonzero buckets.
  The original explicit boundaries and infinity bucket are not recoverable:
  export a distribution over the encoded boundaries, append an empty OTLP
  infinity bucket, and label that provenance. Preserve count/sum/min/max.
- The upstream trace serializer does not serialize `Activity.Events`.
  Map events if present on the wire, but do not claim to restore absent data.

Preserving the production exporter path does not mean recovering information
the exporter discarded. Changing to an OTLP SDK path would violate the goal.

## Failure and resource policy

Use the pinned non-root Debian 13 distroless static image. Azure Linux's
distroless base exceeded the 25 MB uncompressed image budget even though a
containerd-backed Docker Desktop reported a smaller compressed size.
Sum exact uncompressed layer-history bytes in CI rather than weakening the
budget or depending on image-store-specific size semantics.

Malformed input is rejected with counters and a diagnostic. Soft Geneva limits
warn in permissive mode and reject in strict mode; hard safety limits always
reject. Socket startup removes only stale socket nodes, never ordinary files
or active listeners. A single bounded drop-oldest queue decouples ingestion
from the collector. No unbounded retries or response buffering.

The current FSTOP checkout has neither `unix-socket/v1` nor `configEnv`.
This repository retains source declarations requiring that capability; they
are not a validated or staged pack until the companion implementation lands.
