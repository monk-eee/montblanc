# Contributing to Montblanc

Montblanc is a small, focused Rust bridge—one crate, no `unsafe`, no cloud agent bloat. If you're fixing a wire edge case from a real `.NET` service or tightening backpressure or FSTOP integration, you're in the right place.

For security issues, don't open a public issue or PR; use [SECURITY.md](SECURITY.md).

## Before writing code

- Start with the [specification](docs/specs/montblanc.md), [implementation record](docs/implementation.md), and [ADR 0001](docs/adr.d/0001-wire-fidelity-and-runtime.md).
- For protocol, mapping, or runtime changes, open a short GitHub issue first if the behavior is non-obvious.
- Keep it one crate and follow the runtime rules in [AGENTS.md](AGENTS.md): `azuniverse-runtime` owns task execution (`arty` across available cores, monitor disabled, Tokio as reactor only), no `unsafe`, and no panics or `.unwrap()` on request paths.
- Never fake telemetry semantics that Geneva's wire format threw away. If an exporter version behaves differently on the wire, pin and test against the real NuGet package rather than inventing a synthetic assumption.

## Local checks

Rust `1.100.0` is pinned in [rust-toolchain.toml](rust-toolchain.toml).

```sh
cargo fmt --check
cargo clippy --locked --all-targets --all-features -- -D warnings
cargo test --locked
python3 -m unittest discover -s packaging -p "test_*.py"
```

On Linux with the .NET 10 SDK installed, run the real Geneva exporter integration test too:

```sh
dotnet publish tests/dotnet/GenevaProbe.csproj \
  --runtime linux-x64 --self-contained true --configuration Release \
  --output target/dotnet-probe -p:RestoreLockedMode=true

MONTBLANC_DOTNET_PROBE="$PWD/target/dotnet-probe/GenevaProbe" \
  cargo test --locked --features dotnet-tests --test bridge -- --test-threads=1
```

If you touch [fstop/](fstop/) or [smokey/suite.yaml](smokey/suite.yaml), validate both offline:

```sh
fstop pack check fstop --json
smokey check smokey/suite.yaml
smokey lint smokey/suite.yaml --deny-warnings
smokey list --suite smokey/suite.yaml --profile fstop --json
```

## Pull requests

- Keep PRs focused and explain the concrete problem, what changed, and how you tested it (including anything you couldn't run locally).
- Add regression tests for new wire cases or bug fixes in [tests/protocol.rs](tests/protocol.rs) (portable) and [tests/bridge.rs](tests/bridge.rs) (Linux built-binary round trips).
- Use portable tooling—don't add PowerShell scripts to the repository.
- By submitting a contribution, you agree to license it under the repository's dual license ([MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE)).
