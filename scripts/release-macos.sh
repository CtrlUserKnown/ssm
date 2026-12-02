#!/usr/bin/env bash
# Build, sign, package, and upload the macOS release tarballs for a tag.
#
# GitHub Actions builds the Linux targets on a tag push; macOS is built HERE, on
# your Mac, because we have no Apple Developer account to notarize in CI and the
# stable self-signed identity that keeps biometric unlock working lives only in
# your local keychain. This script produces both darwin arches from one Apple
# Silicon Mac (Xcode ships both SDKs) and attaches them to the same Release.
#
# Prerequisites:
#   - Xcode command-line tools, Rust, and the `gh` CLI (authenticated).
#   - The self-signed code-signing identity `sign-macos.sh` expects
#     (default: ssm-codesign) present in your keychain.
#
# Usage:
#   scripts/release-macos.sh vX.Y[-beta.N] [SIGNING_IDENTITY]
#
# Push a validated version tag and wait for Linux CI to upload assets, then run
# this script. It publishes the draft only after all four platform bundles are
# present with their checksum and signature sidecars.
set -euo pipefail

TAG="${1:?usage: release-macos.sh vX.Y[-beta.N] [signing-identity]}"
IDENTITY="${2:-ssm-codesign}"
MINISIGN_KEY="${SSM_MINISIGN_SECRET_KEY:?set SSM_MINISIGN_SECRET_KEY to the Minisign secret key file contents}"
UPDATE_PUBKEY="${SSM_UPDATE_PUBKEY:?set SSM_UPDATE_PUBKEY to the pinned Minisign public key}"

if [ "$(uname -s)" != "Darwin" ]; then
  echo "error: run this on macOS (got $(uname -s))." >&2
  exit 1
fi

# Resolve the repo root so the script works from anywhere.
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
python3 scripts/validate-release.py "$TAG"

TARGETS="aarch64-apple-darwin x86_64-apple-darwin"
ARTIFACTS=""

for target in $TARGETS; do
  echo "==> $target: building"
  rustup target add "$target" >/dev/null 2>&1 || true
  # Bake the tag in exactly as CI does (build.rs strips the leading `v`).
  SSM_VERSION="$TAG" SSM_UPDATE_PUBKEY="$UPDATE_PUBKEY" cargo build --release --locked --target "$target"

  bin="target/$target/release/ssm"
  echo "==> $target: signing as '$IDENTITY'"
  scripts/sign-macos.sh "$IDENTITY" "$bin"

  # Package identically to build.yml so the updater + install.sh find the binary.
  dist="ssm-$target"
  rm -rf "$dist" "$dist.tar.gz" "$dist.tar.gz.sha256"
  mkdir -p "$dist"
  cp "$bin" "$dist/"
  cp README.md LICENSE "$dist/" 2>/dev/null || true
  tar -czf "$dist.tar.gz" "$dist"
  shasum -a 256 "$dist.tar.gz" > "$dist.tar.gz.sha256"
  keyfile="$(mktemp)"
  chmod 600 "$keyfile"
  printf '%s\n' "$MINISIGN_KEY" > "$keyfile"
  minisign -Sm "$dist.tar.gz" -s "$keyfile" -W
  rm -f "$keyfile"
  rm -rf "$dist"

  ARTIFACTS="$ARTIFACTS $dist.tar.gz $dist.tar.gz.sha256 $dist.tar.gz.minisig"
done

# Make sure the Release exists (CI may not have run yet), then upload.
if ! gh release view "$TAG" >/dev/null 2>&1; then
  echo "==> creating release $TAG"
  notes="$(mktemp)"
  python3 scripts/release-notes.py "$TAG" > "$notes"
  if [[ "$TAG" == *-* ]]; then
    gh release create "$TAG" --draft --prerelease --title "ssm $TAG" --notes-file "$notes"
  else
    gh release create "$TAG" --draft --title "ssm $TAG" --notes-file "$notes"
  fi
  rm -f "$notes"
fi

echo "==> uploading macOS assets to $TAG"
# shellcheck disable=SC2086
gh release upload "$TAG" $ARTIFACTS --clobber

echo "==> checking complete release assets"
release_assets="$(gh release view "$TAG" --json assets --jq '.assets[].name')"
for target in x86_64-unknown-linux-gnu aarch64-unknown-linux-gnu aarch64-apple-darwin x86_64-apple-darwin; do
  asset="ssm-${target}.tar.gz"
  for required in "$asset" "$asset.sha256" "$asset.minisig"; do
    if ! printf '%s\n' "$release_assets" | grep -Fxq "$required"; then
      echo "error: release is missing $required; leaving it as a draft" >&2
      exit 1
    fi
  done
done

release_id="$(gh release view "$TAG" --json databaseId --jq '.databaseId')"
gh api --method PATCH "repos/{owner}/{repo}/releases/${release_id}" -F draft=false

echo "Done. Release $TAG is published and ready for update checks."
