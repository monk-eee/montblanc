# Security policy

## Reporting a vulnerability

Report suspected vulnerabilities privately through [GitHub's security advisory form](https://github.com/monk-eee/montblanc/security/advisories/new). Please don't open a public issue or pull request for security reports.

Include the affected version or commit, the impact, and the smallest synthetic reproduction you can share. Strip any tokens, connection strings, or internal hostnames before attaching logs or payloads.

## Scope and threat model

Montblanc is a local development and test telemetry bridge. It is designed to sit on private Unix domain sockets inside an isolated local container network and forward OTLP/HTTP to a local collector—not to be exposed directly to the public internet.

Even in local use, untrusted or malformed frames can arrive over the sockets, so Montblanc enforces hard bounds on frame sizes, MessagePack nesting depth, gzip expansion, concurrent socket connections, queue items and encoded bytes, outgoing HTTP timeouts, and collector response bodies. It rejects credentials in `OTEL_EXPORTER_OTLP_ENDPOINT`, disables HTTP redirects and ambient proxies, and never unlinks active sockets or regular files at startup.

## Verifying releases

Every tagged release publishes `SHA256SUMS`, a Cargo SPDX 2.3 SBOM (`montblanc-<version>-cargo.spdx.json`), and signed GitHub build provenance attestations for both the static Linux archives and the multi-arch GHCR images:

```sh
gh attestation verify oci://ghcr.io/monk-eee/montblanc:0.1.1 --repo monk-eee/montblanc
gh attestation verify montblanc-0.1.1-x86_64-unknown-linux-gnu.tar.gz --repo monk-eee/montblanc
```

GitHub build attestations prove the artifact was built from this repository's release workflow; they are not OS code signatures.
