# Implementation and compatibility

The [specification](specs/montblanc.md) is the retained product target, not a
claim that every companion FSTOP capability already exists.

## What is implemented

Montblanc is one Rust crate with a Linux executable and environment-only
configuration. It uses `azuniverse-runtime` directly: arty owns application
tasks across available cores, monitoring is disabled, and Tokio supplies the
reactor. There is no separate runtime wrapper or telemetry SDK in the service.

Both Unix stream listeners bind before readiness becomes successful.
Socket permissions are `0666`; socket directories must be writable by the
bridge. Existing active sockets and non-socket files are never unlinked.
Shutdown removes only socket inodes owned by that running instance.

| Input | Supported behavior |
| --- | --- |
| Fluent Forward | Incremental MessagePack framing, Forward arrays, packed strings/binary, gzip including concatenated members |
| Geneva logs | Body, severity, timestamps, correlation, audit table, cloud role and structured Part C attributes |
| Geneva traces | IDs, parent, timestamps, .NET span kind, status, attributes, and links/events when present on the wire |
| Geneva MDM | Event 70 TLV, dimensions, FILETIME, integer/double scalars, encoded histograms and exemplars |
| Output | OTLP/HTTP protobuf at `/v1/logs`, `/v1/traces`, `/v1/metrics` |
| Administration | `/readyz`, `/stats`, `healthcheck` and synthetic `probe` CLI |

Unknown MDM fields/versions, malformed frames, duplicate fields and invalid
correlation IDs fail visibly. Fluent chunk acknowledgements are not
implemented: acknowledgement-requesting frames are rejected rather than
falsely acknowledged. Only credential-free HTTP collector endpoints are
accepted; there is no Geneva cloud connection, TLS credential configuration,
proxy inheritance, redirect following or Windows ETW support.

## Fidelity boundaries

The public Geneva serializers were studied at
[`opentelemetry-dotnet-contrib` commit c07ebc9](https://github.com/open-telemetry/opentelemetry-dotnet-contrib/tree/c07ebc94c42dda69ad83029a771112fc45508ef1/src/OpenTelemetry.Exporter.Geneva).
Compatibility tests additionally use the real, pinned NuGet package
`OpenTelemetry.Exporter.Geneva` **1.21.0**, not a substitute exporter.

- Geneva's scalar metric encoding does not retain instrument kind or
  aggregation temporality. Scalars therefore become OTLP gauges. Treating
  every integer as a monotonic counter would fabricate semantics.
- Histogram bounds are the exporter's encoded, quantized distribution, not
  necessarily the application's original explicit boundaries. An empty
  infinity bucket completes the OTLP representation, and the attribute
  `geneva.histogram.bounds=exporter-encoded` identifies the limitation.
- Activity events absent from the Geneva output cannot be reconstructed.
- The bridge preserves received cloud role metadata. It cannot manufacture
  resource metadata the service did not export.

See [ADR 0001](adr.d/0001-wire-fidelity-and-runtime.md) for the decisions.

## Bounds and delivery

- Fluent frames and decompressed payloads: at most 256 KiB; nesting: 32;
  records per frame: 512.
- Geneva's nominal 65,360-byte log frame limit produces warnings in
  permissive mode and rejection in strict mode. Hard safety bounds apply
  in both modes.
- Concurrent socket clients: 32. Incomplete frames time out after five seconds.
- Queue: 1,024 records and a 4 MiB **protobuf encoded-size** budget, with
  drop-oldest eviction. This byte budget is not an exact heap measurement.
- Flush: 512 records or 500 ms. Each signal has an independent export request;
  collector requests time out after two seconds, with a one-second connect
  timeout and a 64 KiB response bound.
- Delivery is best-effort, not durable. Failed batches are counted as dropped;
  there are no retries that can hold ingestion hostage or create duplicates.
- OTLP partial rejection counts reduce `otlp_exported`; partial-success
  warning messages are observable even when nothing was rejected. Collector
  response text is not copied into diagnostics.

`logs_received`, `traces_received` and `metrics_received` count decoded
records, while `otlp_exported` counts records accepted by the collector.
`dropped_frames` includes rejected frames and dropped records; it is not a
wire-frame-only count. `last_error` retains the most recent diagnostic.

The startup probe sends one synthetic Fluent log and MDM metric, then requires
both receive counters and successful-export counters to increase without new
decode/drop errors. It is intended for a quiet startup environment. Concurrent
traffic can affect its counter deltas; the integration tests instead capture
and decode the actual OTLP bodies to prove which records arrived.

## Validation

Portable tests check malformed and fragmented input, packed/gzip variants,
resource/correlation mapping, metric semantics, strict validation, and queue
item/byte eviction.

Linux integration tests run the built executable, connect real Unix streams,
and capture/decode protobuf requests at a local HTTP collector. They cover all
three signals, malformed-client recovery, collector failures, partial success
and warnings, a stalled collector with queue overflow, the startup probe,
socket ownership, and SIGTERM draining.

The optional .NET integration test publishes the actual Geneva exporter and
verifies a correlated log/span, scalar metrics and a histogram at the OTLP
collector. It requires the .NET 10 SDK:

```sh
dotnet publish tests/dotnet/GenevaProbe.csproj \
  --runtime linux-x64 --self-contained true --configuration Release \
  --output target/dotnet-probe -p:RestoreLockedMode=true
MONTBLANC_DOTNET_PROBE="$PWD/target/dotnet-probe/GenevaProbe" \
  cargo test --locked --features dotnet-tests --test bridge -- --test-threads=1
```

For static GNU release validation on Linux:

```sh
RUSTFLAGS="-C target-feature=+crt-static" \
  cargo test --locked --release --target x86_64-unknown-linux-gnu \
  --test bridge -- --test-threads=1 --nocapture
```

Release integration tests measure process-start-to-ready and `/proc` RSS,
enforcing the specification's `<200 ms` and `<30 MiB` thresholds. Debug builds
report measurements without pretending to satisfy release budgets.
Local validation passed 15 portable tests and all 10 Linux integration tests,
including the real .NET exporter. On native Debian/WSL storage, release
process-start-to-ready measurements were 29-87 ms, observed startup RSS was
4,848-5,048 KiB, and the stripped static binary was 5,262,568 bytes.
Executing directly from a Windows-mounted build directory instead produced
24-582 ms measurements and failed the startup threshold; benchmark the Linux
artifact on its actual Linux filesystem, not through the Windows file bridge.
These are local observations, not a guarantee of peak RSS under every workload.
The [workflow](../.github/workflows/rust.yml) also builds the production image,
checks its `<25 MB` uncompressed size and non-root identity, and tests startup
with a read-only root filesystem, dropped capabilities, no new privileges and
writable socket tmpfs mounts. A healthy container alone is not telemetry
delivery evidence.
The pinned production image measures 11,034,624 uncompressed bytes, runs as
UID/GID `65532:65532`, and passed readiness with those hardening settings.
The size gate sums exact, non-human-readable `docker history` layer sizes:
Docker Desktop's containerd image store can report compressed bytes through
`docker image inspect .Size`. That misleading measurement initially hid a
44,191,744-byte Azure Linux image, which was rejected rather than increasing
the budget.

The container uses a pinned Debian 13 distroless static base and a statically
linked GNU binary. Musl is not currently supported by the shared runtime's
Seismograph dependency; no private fork or unsafe workaround is included.

## FSTOP handoff: source only, not staged

The [source pack](../fstop/pack.yaml) declares the reusable `geneva-bridge`
component, private Fluent/MDM contracts and a startup smoke runner. The
[Smokey suite](../smokey/suite.yaml) contains readiness, statistics and actual
synthetic wire/export checks, selected with `quick-probe`.
Its `local` profile is for a runner inside the prepared environment;
its `fstop` profile supplies the host-side lifecycle/discovery hook.

These are drafts pending companion FSTOP support:

1. Implement generic `unix-socket/v1`: safe normalized socket paths, private
   socket outputs, project-scoped tmpfs-backed volumes, directory sharing,
   optional consumer mount paths, health ordering and input environment values.
2. Implement bounded, non-secret `configEnv` for services whose existing
   runtime toggles enable Geneva metrics.
3. Build and publish the bridge and smoke-runner image targets, then stage
   `artifacts.lock.yaml` from their real immutable digests.
4. Wire the actual project OTLP relay and validate its routing/resource stamps.
   The source startup scenario does not establish FSTOP-to-hub delivery.
5. Validate the staged pack and run the native scenario, retaining its receipt
   and Smokey proof. No such receipt is claimed here.

No sibling FSTOP or service repositories have been changed. No fabricated
artifact lock or invented capability approval is included.
