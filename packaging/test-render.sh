#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
version="0.3.0"
assets=(
  "separately-v${version}-x86_64-unknown-linux-gnu.tar.gz"
  "separately-v${version}-x86_64-unknown-linux-gnu.deb"
  "separately-v${version}-aarch64-apple-darwin.tar.gz"
  "separately-v${version}-x86_64-apple-darwin.tar.gz"
  "separately-v${version}-x86_64-pc-windows-msvc.zip"
)
hashes=()
sums="$tmp/SHA256SUMS.txt"
: > "$sums"
for i in "${!assets[@]}"; do
  hashes+=("$(printf '%064x' "$((i + 1))")")
  printf '%s  %s\n' "${hashes[$i]}" "${assets[$i]}" >> "$sums"
done

assert_contains() {
  if ! grep -F -- "$1" "$2" >/dev/null; then
    echo "expected '$1' in $2" >&2
    exit 1
  fi
}

out="$tmp/rendered"
bash "$root/packaging/render.sh" "$version" "$sums" "$out" --strict
formula="$out/homebrew/separately.rb"
assert_contains "sha256 \"${hashes[0]}\"" "$formula"
assert_contains "sha256 \"${hashes[2]}\"" "$formula"
assert_contains "sha256 \"${hashes[3]}\"" "$formula"
assert_contains "\"hash\": \"${hashes[4]}\"" "$out/scoop/separately.json"
assert_contains "InstallerSha256: ${hashes[4]}" "$out/winget/smresponsibilities.Separately.installer.yaml"
assert_contains "sha256sums=('${hashes[0]}')" "$out/aur/PKGBUILD"

url_out="$tmp/rendered-with-url"
bash "$root/packaging/render.sh" "$version" "$sums" "$url_out" http://127.0.0.1:8123 --strict
assert_contains "http://127.0.0.1:8123/separately-v${version}-x86_64-unknown-linux-gnu.tar.gz" "$url_out/homebrew/separately.rb"

partial_sums="$tmp/partial-SHA256SUMS.txt"
awk -v asset="${assets[3]}" '$2 != asset' "$sums" > "$partial_sums"
if bash "$root/packaging/render.sh" "$version" "$partial_sums" "$tmp/should-not-render" --strict 2>"$tmp/strict-error.txt"; then
  echo "strict render unexpectedly accepted missing checksum for ${assets[3]}" >&2
  exit 1
fi
assert_contains "missing or invalid SHA-256 for ${assets[3]}" "$tmp/strict-error.txt"

echo "packaging renderer strict checks passed"
