#!/usr/bin/env bash
# Deterministic package-manager manifest renderer for SEP-043.
# Usage: bash packaging/render.sh <version> <SHA256SUMS.txt> <out-dir> [base-url]
set -euo pipefail

if [ "$#" -lt 3 ] || [ "$#" -gt 4 ]; then
  echo "usage: render.sh <version> <SHA256SUMS.txt> <out-dir> [base-url]" >&2
  exit 2
fi
version="$1"
sums="$2"
out="$3"
base_url="${4:-https://github.com/smresponsibilities/separately/releases/download/v${version}}"
root="$(cd "$(dirname "$0")/.." && pwd)"

sha_for() {
  local asset="$1"
  awk -v asset="$asset" '$2 == asset { print $1; found = 1 } END { if (!found) exit 1 }' "$sums" 2>/dev/null || true
}

linux_x64="$(sha_for "separately-v${version}-x86_64-unknown-linux-gnu.tar.gz")"
linux_deb="$(sha_for "separately-v${version}-x86_64-unknown-linux-gnu.deb")"
mac_arm64="$(sha_for "separately-v${version}-aarch64-apple-darwin.tar.gz")"
mac_x64="$(sha_for "separately-v${version}-x86_64-apple-darwin.tar.gz")"
win_x64="$(sha_for "separately-v${version}-x86_64-pc-windows-msvc.zip")"

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

render() {
  local template="$1" dest="$2"
  mkdir -p "$(dirname "$dest")"
  sed \
    -e "s|{{BASE_URL}}|${base_url}|g" \
    -e "s|{{VERSION}}|${version}|g" \
    -e "s|{{SHA256_LINUX_X64}}|${linux_x64}|g" \
    -e "s|{{SHA256_LINUX_DEB}}|${linux_deb}|g" \
    -e "s|{{SHA256_MACOS_ARM64}}|${mac_arm64}|g" \
    -e "s|{{SHA256_MACOS_X64}}|${mac_x64}|g" \
    -e "s|{{SHA256_WINDOWS_X64}}|${win_x64}|g" \
    "$template" | tr -d '\r' > "$tmp/out"
  if grep -En '\{\{|\}\}' "$tmp/out" >&2; then
    echo "render.sh: unexpanded placeholder in $template" >&2
    exit 1
  fi
  mv "$tmp/out" "$dest"
  chmod 644 "$dest" 2>/dev/null || true
}

rm -rf "$out"
mkdir -p "$out"
render "$root/packaging/winget/smresponsibilities.Separately.yaml.tmpl" "$out/winget/smresponsibilities.Separately.yaml"
render "$root/packaging/winget/smresponsibilities.Separately.installer.yaml.tmpl" "$out/winget/smresponsibilities.Separately.installer.yaml"
render "$root/packaging/winget/smresponsibilities.Separately.locale.en-US.yaml.tmpl" "$out/winget/smresponsibilities.Separately.locale.en-US.yaml"
render "$root/packaging/scoop/separately.json.tmpl" "$out/scoop/separately.json"
render "$root/packaging/homebrew/separately.rb.tmpl" "$out/homebrew/separately.rb"
render "$root/packaging/aur/PKGBUILD.tmpl" "$out/aur/PKGBUILD"

echo "rendered packaging for $version into $out"
