<p align="center">
  <img src="assets/montblanc_logo.jpg" alt="Montblanc - the Geneva telemetry bridge" width="480">
</p>

# Montblanc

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

## Container

```sh
docker build --target runtime -t montblanc:local .
docker run --rm --read-only --cap-drop ALL \
  --security-opt no-new-privileges:true \
  --tmpfs /var/run/mdsd:rw,mode=0777,size=4m \
  --tmpfs /var/etw:rw,mode=0777,size=4m \
  montblanc:local
```

This standalone command checks startup only. Service containers need shared
socket-directory volumes and a reachable OTLP collector for telemetry delivery.
The [FSTOP handoff](docs/implementation.md#fstop-handoff-source-only-not-staged)
records the remaining generic socket-wiring and staging requirements.

## License

Available under either [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE).
