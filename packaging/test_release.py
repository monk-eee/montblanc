"""Unit tests for Montblanc's release packaging and changelog extraction scripts."""

import hashlib
import tarfile
import tempfile
import unittest
from pathlib import Path

import release
import release_notes

ROOT = Path(__file__).resolve().parents[1]


class ReleaseToolingTests(unittest.TestCase):
    def test_release_version_matches_cargo_toml_and_rejects_mismatch(self) -> None:
        version = release.release_version(ROOT / "Cargo.toml")
        self.assertEqual(release.release_version(ROOT / "Cargo.toml", f"v{version}"), version)
        with self.assertRaises(ValueError):
            release.release_version(ROOT / "Cargo.toml", "v99.0.0")

    def test_ghcr_image_lowercases_and_rejects_invalid_names(self) -> None:
        self.assertEqual(
            release.ghcr_image("Monk-EEE/MontBlanc"),
            "ghcr.io/monk-eee/montblanc",
        )
        with self.assertRaises(ValueError):
            release.ghcr_image("invalid/repo/name")

    def test_package_and_checksums_include_binary_licenses_and_sbom(self) -> None:
        version = release.release_version(ROOT / "Cargo.toml")
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            binary = root / "montblanc"
            binary.write_bytes(b"synthetic-elf")
            dist = root / "dist"
            archive = release.package(
                version,
                "x86_64-unknown-linux-gnu",
                binary,
                dist,
            )
            self.assertEqual(archive.name, f"montblanc-{version}-x86_64-unknown-linux-gnu.tar.gz")
            with tarfile.open(archive, "r:gz") as tar:
                members = {member.name: member.mode for member in tar.getmembers()}
            self.assertEqual(
                members,
                {
                    "montblanc": 0o755,
                    "LICENSE-MIT": 0o644,
                    "LICENSE-APACHE": 0o644,
                },
            )
            sbom = dist / f"montblanc-{version}-cargo.spdx.json"
            sbom.write_text('{"spdxVersion": "SPDX-2.3"}\n', encoding="utf-8")
            sums = release.checksums(dist)
            lines = sums.read_text(encoding="ascii").splitlines()
            self.assertEqual(len(lines), 2)
            expected = hashlib.sha256(archive.read_bytes()).hexdigest()
            self.assertIn(f"{expected}  {archive.name}", lines)

    def test_unsupported_target_is_rejected(self) -> None:
        version = release.release_version(ROOT / "Cargo.toml")
        with tempfile.TemporaryDirectory() as tmp:
            binary = Path(tmp, "montblanc.exe")
            binary.write_bytes(b"mz")
            with self.assertRaises(ValueError):
                release.package(version, "x86_64-pc-windows-msvc", binary, Path(tmp, "dist"))

    def test_changelog_extracts_current_release_and_never_falls_back(self) -> None:
        version = release.release_version(ROOT / "Cargo.toml")
        changelog = (ROOT / "CHANGELOG.md").read_text(encoding="utf-8")
        extracted = release_notes.notes(changelog, f"v{version}")
        self.assertTrue(extracted.strip())
        self.assertNotIn("## [Unreleased]", extracted)
        self.assertIn("OpenTelemetry.Exporter.Geneva", release_notes.notes(changelog, "v0.1.0"))
        with self.assertRaises(ValueError):
            release_notes.notes(changelog, "v99.0.0", preview=False)
        preview = release_notes.notes(changelog, "v99.0.0", preview=True)
        self.assertIn("Preview of v99.0.0", preview)


if __name__ == "__main__":
    unittest.main()
