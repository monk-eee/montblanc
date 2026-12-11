# /// script
# requires-python = ">=3.11"
# dependencies = []
# ///
"""Resolve release metadata, package static Linux binaries, and checksum release assets."""

import argparse
import hashlib
import re
import tarfile
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SUPPORTED_TARGETS = frozenset({
    "x86_64-unknown-linux-gnu",
    "aarch64-unknown-linux-gnu",
})


def version_number(value: str) -> str:
    value = value.removeprefix("v")
    if not re.fullmatch(
        r"(?:0|[1-9]\d*)(?:\.(?:0|[1-9]\d*)){2}(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?",
        value,
        re.ASCII,
    ):
        raise ValueError("expected a pinned release version, e.g. v0.1.0")
    return value


def release_version(manifest: Path = ROOT / "Cargo.toml", tag: str | None = None) -> str:
    with manifest.open("rb") as src:
        version = version_number(tomllib.load(src)["package"]["version"])
    if tag is not None and tag != f"v{version}":
        raise ValueError(f"release tag {tag!r} does not match Cargo.toml version v{version}")
    if "+" in version or len(version) > 128:
        raise ValueError("release version cannot be used as an OCI image tag")
    return version


def ghcr_image(repository: str) -> str:
    repository = repository.lower()
    if not re.fullmatch(r"[a-z0-9-]+/[a-z0-9]+(?:(?:[._]|__|-+)[a-z0-9]+)*", repository):
        raise ValueError("expected a GitHub owner/repository usable as an OCI image name")
    return f"ghcr.io/{repository}"


def asset_name(version: str, target: str) -> str:
    version = version_number(version)
    if target not in SUPPORTED_TARGETS:
        raise ValueError(f"unsupported release target: {target}")
    return f"montblanc-{version}-{target}.tar.gz"


def package(
    version: str,
    target: str,
    binary: Path,
    dist: Path,
    manifest: Path = ROOT / "Cargo.toml",
) -> Path:
    version = release_version(manifest, f"v{version_number(version)}")
    if target not in SUPPORTED_TARGETS:
        raise ValueError(f"unsupported release target: {target}")
    if not binary.is_file():
        raise FileNotFoundError(binary)
    dist.mkdir(parents=True, exist_ok=True)
    archive = dist / asset_name(version, target)
    files = [
        (binary, "montblanc", 0o755),
        (ROOT / "LICENSE-MIT", "LICENSE-MIT", 0o644),
        (ROOT / "LICENSE-APACHE", "LICENSE-APACHE", 0o644),
    ]
    with tarfile.open(archive, "w:gz", dereference=True) as tar:
        for path, name, mode in files:
            info = tar.gettarinfo(str(path), arcname=name)
            info.mode = mode
            info.uid = 0
            info.gid = 0
            info.uname = ""
            info.gname = ""
            with path.open("rb") as src:
                tar.addfile(info, src)
    return archive


def checksums(dist: Path) -> Path:
    archives = sorted(dist.glob("montblanc-*.tar.gz"))
    if not archives:
        raise ValueError("no release archives found")
    lines = []
    for path in sorted([*archives, *dist.glob("montblanc-*-cargo.spdx.json")]):
        with path.open("rb") as src:
            lines.append(f"{hashlib.file_digest(src, 'sha256').hexdigest()}  {path.name}\n")
    out = dist / "SHA256SUMS"
    out.write_text("".join(lines), encoding="ascii", newline="\n")
    return out


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("version").add_argument("--tag")
    commands.add_parser("ghcr-image").add_argument("--repository", required=True)
    build = commands.add_parser("archive")
    build.add_argument("--version", required=True)
    build.add_argument("--target", required=True)
    build.add_argument("--binary", type=Path, required=True)
    for sub in (build, commands.add_parser("checksums")):
        sub.add_argument("--dist", type=Path, default=Path("dist"))
    args = parser.parse_args()
    if args.command == "archive":
        print(package(args.version, args.target, args.binary, args.dist))
    elif args.command == "checksums":
        print(checksums(args.dist))
    elif args.command == "version":
        print(release_version(tag=args.tag))
    else:
        print(ghcr_image(args.repository))
