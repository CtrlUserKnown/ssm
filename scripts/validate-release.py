#!/usr/bin/env python3
"""Validate a public major.minor release tag against Cargo.toml and CHANGELOG."""

import re
import sys
import tomllib
from pathlib import Path


def fail(message: str) -> None:
    print(f"release validation failed: {message}", file=sys.stderr)
    raise SystemExit(1)


if len(sys.argv) != 2:
    fail("usage: validate-release.py vX.Y[-beta.N]")

tag = sys.argv[1]
if not tag.startswith("v"):
    fail("tag must start with 'v'")
version = tag[1:]
match = re.fullmatch(
    r"(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(?:-beta\.(0|[1-9][0-9]*))?",
    version,
)
if not match:
    fail(f"{tag!r} must use public version format vMAJOR.MINOR[-beta.N]")
major, minor, beta = match.groups()
cargo_version = f"{major}.{minor}.0" + (f"-beta.{beta}" if beta is not None else "")

with Path("Cargo.toml").open("rb") as cargo_file:
    package_version = tomllib.load(cargo_file)["package"]["version"]
if cargo_version != package_version:
    fail(
        f"tag {tag} maps to Cargo version {cargo_version}, "
        f"but Cargo.toml declares {package_version}"
    )

changelog = Path("CHANGELOG").read_text(encoding="utf-8")
if not re.search(rf"^## \[{re.escape(version)}\](?:\s|$)", changelog, re.MULTILINE):
    fail(f"CHANGELOG has no section for version {version}")

print(f"validated release {tag}")
