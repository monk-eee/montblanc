# Specification: Montblanc (`geneva-bridge`) + FSTOP `unix-socket/v1`

This is the retained product specification supplied at inception. Montblanc is
the product and binary name; `geneva-bridge` remains the reusable pack identity.
Requirements here are targets, not claims of delivered compatibility. The
[implementation record](../implementation.md) distinguishes evidence and gaps.

## 1. Goals and non-goals

### Goals

- Onboard .NET services using `OpenTelemetry.Exporter.Geneva`, including
  `Docs.TaxonomyService`, to FSTOP with zero telemetry code changes.
- Preserve the production Geneva exporter path locally: Part A/B/C
  serialization, `cloud.role`, custom meters and Geneva limits. Surface signals
  in the existing shared Loki, Tempo, Prometheus and Grafana hub.
- Keep FSTOP core entirely service- and Geneva-agnostic.

### Non-goals

- Windows ETW (`EtwSession=OpenTelemetry`, legacy Windows `MonAgentHost`):
  Linux containers only.
- Real Geneva GCS/MDS/MDM accounts, certificates or cloud ingestion.
- Arbitrary host bind mounts in packs.

## 2. Architecture

```text
Unchanged service container / OpenTelemetry.Exporter.Geneva
  logs + traces -> unix:/var/run/mdsd/default_fluent.socket
  metrics       -> unix:/var/etw/mdm_ifx.socket
          | ephemeral tmpfs volumes |
Montblanc / geneva-bridge container
  Fluent Forward / MessagePack UDS -> OTLP logs + traces
  MDM binary TLV UDS               -> OTLP metrics
  HTTP :18080 /readyz + /stats
          | OTLP/HTTP http://lgtm:4318 |
FSTOP project relay -> shared telemetry hub
  stamps service.namespace=<project>, redacts and routes
  to Loki / Tempo / Prometheus / Grafana
```

## 3. Part A: standalone bridge

### 3.1 Runtime and packaging

- One static Linux Rust binary; no runtime dependencies.
- Minimal non-root distroless / Azure Linux 3 container, UID/GID 65532.
- Read-only root filesystem, all capabilities dropped, no new privileges.
- Targets: image <25 MB, RSS <30 MB, startup to readiness <200 ms.
- Environment-only configuration, no secrets:

| Variable | Default |
| --- | --- |
| `GENEVA_FLUENT_SOCKET` | `/var/run/mdsd/default_fluent.socket` |
| `GENEVA_MDM_SOCKET` | `/var/etw/mdm_ifx.socket` |
| `GENEVA_ADMIN_ADDR` | `0.0.0.0:18080` |
| `OTEL_EXPORTER_OTLP_ENDPOINT` | injected by FSTOP: `http://lgtm:4318` |
| `GENEVA_STRICT_VALIDATION` | `false` |

Validation diagnoses Geneva limits, including more than ten metric dimensions,
invalid metric names and oversized log frames.

### 3.2 Geneva logs and traces: mdsd UDS

Unix stream socket (`AF_UNIX`, `SOCK_STREAM`). Unlink stale sockets at startup,
bind and chmod 0666 so service containers with different UIDs can connect.

Decode Fluent Forward MessagePack frames:
`[tag, [[timestamp, record_map], ...]]`, including packed/compressed variants
used by `MsgPackLogExporter` / `MsgPackTraceExporter`.

**Traces:** tag `Span`, or records with `env_dt_traceId`, `env_dt_spanId` and
`startTime`.

- `env_dt_traceId` -> `trace_id`, `env_dt_spanId` -> `span_id`,
  `parentId` -> `parent_span_id`.
- Map `name`, `kind`, `startTime` / `env_time` to name, kind and start/end
  timestamps; `success` / `statusMessage` to Status; `links` / `events` to
  span links/events.
- `env_cloud_role` / `cloud.role` -> resource `service.name`;
  `env_cloud_roleInstance` -> `service.instance.id`.
- Remaining Part B / Part C fields become span attributes.
- POST to `${OTEL_EXPORTER_OTLP_ENDPOINT}/v1/traces`.

**Logs:** all other tags, including `Log` and
`OpenTelemetry.Audit.Geneva`.

- `env_time` -> `time_unix_nano`; map `severityNumber`, `severityText`, `body`.
- `env_dt_traceId` / `env_dt_spanId` -> log correlation.
- Tag -> `geneva.table`; `cloud.role` -> `service.name`.
- POST to `${OTEL_EXPORTER_OTLP_ENDPOINT}/v1/logs`.

### 3.3 Geneva metrics: mdm_ifx UDS

Unix stream socket, bound and chmod 0666 before readiness.
Match `Endpoint=unix:/var/etw/mdm_ifx.socket;Account=...;Namespace=...`.
Implement the public MetricsExtension binary TLV format from
`opentelemetry-dotnet-contrib`, `OpenTelemetry.Exporter.Geneva/Metrics/`.

- Decode event type, integer/double/externally aggregated value, Account,
  Namespace, MetricName, timestamp, dimension keys/values and histogram buckets.
- Preserve `geneva.account` and `geneva.namespace` as resource/scope
  attributes, dimensions as datapoint attributes, and `cloud.role` as
  `service.name`.
- POST to `${OTEL_EXPORTER_OTLP_ENDPOINT}/v1/metrics`.
- Intended OTLP coverage includes gauges, sums and histograms, subject to what
  the actual wire format can distinguish without inventing lost information.

### 3.4 Readiness, observability and backpressure

- GET `/readyz`: 200, body `ready`, only once both UDS listeners accept.
- GET `/stats`: JSON counters `logs_received`, `traces_received`,
  `metrics_received`, `otlp_exported`, `decode_errors`, `dropped_frames`,
  `last_error`. Receipt must prove actual valid exporter frames, not merely
  successful socket binding.
- Bounded in-memory queue, periodic batch flush (500 ms / 512 items),
  drop-oldest overflow. A stalled collector must not block SDK exporters.

### 3.5 Pack inventory

```text
Dockerfile
fstop/
  pack.yaml
  components/geneva-bridge.yaml
  contracts/geneva-mdsd-v1.yaml
  contracts/geneva-mdm-v1.yaml
  dashboards/geneva-bridge.json  (optional)
smokey/
  suite.yaml
```

Startup smoke must check readiness and synthetic Fluent/MDM frame round trips.

## 4. Part B: generic FSTOP `unix-socket/v1`

FSTOP adds no Geneva knowledge. This is a companion change in FSTOP, not bridge
logic.

### 4.1 Schema

- Packs declare `requires: [unix-socket/v1]`.
- `contracts.rs`: add `Protocol::UnixSocket`, YAML `protocol: unix-socket`.
  No HTTP readiness or operations on a Unix-socket contract, as with `tcp`.
- `pack.rs`: provider outputs accept `socket: <absolute-path>` instead of
  `port`; inputs accept optional `mountPath`, defaulting to the provider path.

```yaml
provides:
  admin: {contract: http-ready-v1, port: 18080, path: /readyz}
  mdsd: {contract: geneva-mdsd-v1, socket: /var/run/mdsd/default_fluent.socket}
  mdm: {contract: geneva-mdm-v1, socket: /var/etw/mdm_ifx.socket}
```

### 4.2 Rendering and security invariants

- Validate normalized absolute POSIX paths: no `..`, trailing slash or empty
  parent.
- Parent must be under `/var/run/<name>`, `/run/<name>`, `/var/etw`, or
  `/tmp/<name>`. Reject `/`, `/etc`, `/proc`, `/sys`, `/dev`, and `docker.sock`.
- Never admit a Unix-socket output in `publicOutputs`.
- Allocate one project-scoped, tmpfs-backed **named Docker volume per provider
  socket directory**, not per consumer. Example name `ipc-<provider>-<output>`.
  Options: `{type: tmpfs, device: tmpfs, o: "size=4m,mode=0777"}`.
- Never mount arbitrary host paths. ADR 0020 teardown removes project volumes
  on `fstop env delete`.
- Consumers depend on the provider being healthy before starting.
- Inject `FSTOP_INPUT_<KEY>=unix://<socket-path>`.
- Validate consumer `mountPath` under the same rules; prevent conflicting
  mounts/overlays and handle shared provider directories deterministically.

### 4.3 Non-secret static component configuration

Taxonomy enables Geneva metrics only if `GenevaMetricAccountName` and
`GenevaMetricNamespace` are non-empty.

Add a bounded optional `PackComponent.configEnv` map. Reuse normalized
`SECRET_KEYS` rejection from `contracts.rs`; no credentials, tokens or
connection strings enter packs. Reserve FSTOP-injected variables to prevent
overriding orchestration or telemetry configuration.

## 5. Part C: unchanged Taxonomy telemetry onboarding

Only add Dockerfile, Smokey suite and FSTOP declarations to
`Docs.TaxonomyService`; no C# telemetry edits.

```yaml
apiVersion: fstop.dev/v1
kind: Pack
id: docs-taxonomy-dotnet
version: "0.1.0"
requires: [azure-blob-table/v1, init-job/v1, unix-socket/v1, contracts/v1]
artifactLock: artifacts.lock.yaml
imports:
  - {pack: geneva-bridge, version: "0.1.0", as: geneva}
components:
  - components/storage.yaml
  - components/seed.yaml
  - components/taxonomy-api.yaml
seeds:
  - {id: demo, component: seed, dependsOn: [storage], fixtureSet: demo, idempotent: true}
wiring:
  - {consumer: taxonomy-api, requires: blobs, provider: storage}
  - {consumer: taxonomy-api, requires: table, provider: storage}
  - {consumer: taxonomy-api, requires: geneva-logs, provider: geneva.geneva-bridge}
  - {consumer: taxonomy-api, requires: geneva-metrics, provider: geneva.geneva-bridge}
smokey:
  suite: ../smokey/suite.yaml
  profile: local
  quickProbeTag: quick-probe
```

API component readiness probes GET `/taxonomies/ms.topic` through a case set;
no `/healthz` is needed. Its `configEnv` sets:

```yaml
configEnv:
  ASPNETCORE_URLS: http://0.0.0.0:8080
  GenevaMetricAccountName: local-dev
  GenevaMetricNamespace: TaxonomyService
```
