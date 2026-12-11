# Working on Montblanc

Montblanc is a Linux Geneva-to-OTLP bridge, not a Geneva cloud agent.
Start with the [specification](docs/specs/montblanc.md), the
[implementation record](docs/implementation.md) and
[architecture decision](docs/adr.d/0001-wire-fidelity-and-runtime.md).

- Keep one Rust crate; split modules by real protocol/runtime boundaries.
- Reuse public foundation crates directly. `azuniverse-runtime` owns execution:
  arty across available cores, monitor disabled, Tokio only as reactor.
- No unsafe Rust, panics, unwraps or placeholders on request paths.
- Bound frame sizes, nesting, connection concurrency, queue items and bytes,
  decompression, outgoing requests and response bodies.
- Invalid/unsupported input and export failure must be observable. Never
  fabricate missing telemetry semantics or claim compatibility from synthetic
  fixtures alone.
- Preserve standalone operation. FSTOP owns orchestration; Smokey owns portable
  assertions. Do not invent artifact pins or hide unsupported capabilities.
- Use portable tooling; do not add PowerShell scripts.

Run `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, and
`cargo test`. Linux integration tests must exercise the built executable with
real Unix streams and capture/decode OTLP at a local HTTP collector.
Keep compatibility claims tied to the exact exporter version tested.
