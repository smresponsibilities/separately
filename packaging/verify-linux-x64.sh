#!/usr/bin/env bash
# Inspect self-built packages and exercise the binaries without installing them.
set -euo pipefail
umask 022
if [[ $# != 3 ]]; then
  echo 'usage: verify-linux-x64.sh <version> <binary> <output-dir>' >&2
  exit 2
fi
version=$1
binary=$2
output=$3
if [[ ! $version =~ ^[0-9]+\.[0-9]+\.[0-9]+([.-][0-9A-Za-z.-]+)?$ ]]; then
  echo 'invalid package version' >&2
  exit 2
fi
here="$(cd -- "$(dirname -- "$0")" && pwd)"
asset="$output/separately-v${version}-x86_64-unknown-linux-gnu"
scratch="$(mktemp -d)"
trap 'rm -rf -- "$scratch"' EXIT
mkdir "$scratch/tar" "$scratch/deb"
tar -tzf "$asset.tar.gz" | LC_ALL=C sort > "$scratch/tar-files"
printf '%s\n' LICENSE README.md separately | diff - "$scratch/tar-files"
tar --numeric-owner -tvzf "$asset.tar.gz" |
  awk '$2 != "0/0" || substr($1, 1, 1) != "-" { bad = 1 } END { exit bad }'
test "$(dpkg-deb -f "$asset.deb" Package)" = separately
test "$(dpkg-deb -f "$asset.deb" Version)" = "$version"
test "$(dpkg-deb -f "$asset.deb" Architecture)" = amd64
expected_depends="$(bash "$here/linux-x64-depends.sh" "$binary")"
test "$(dpkg-deb -f "$asset.deb" Depends)" = "$expected_depends"
dpkg-deb --fsys-tarfile "$asset.deb" | tar -tf - | sed '/\/$/d' | LC_ALL=C sort > "$scratch/deb-files"
printf '%s\n' ./usr/bin/separately ./usr/share/doc/separately/README.md ./usr/share/doc/separately/copyright | diff - "$scratch/deb-files"
dpkg-deb --fsys-tarfile "$asset.deb" | tar --numeric-owner -tvf - |
  awk '$2 != "0/0" || substr($1, 1, 1) !~ /[-d]/ { bad = 1 } END { exit bad }'
tar -xzf "$asset.tar.gz" --no-same-owner -C "$scratch/tar"
dpkg-deb -x "$asset.deb" "$scratch/deb"
deb_docs="$scratch/deb/usr/share/doc/separately"
cmp -- "$here/../LICENSE" "$scratch/tar/LICENSE"
cmp -- "$scratch/tar/LICENSE" "$deb_docs/copyright"
cmp -- "$here/linux/README.md" "$scratch/tar/README.md"
cmp -- "$scratch/tar/README.md" "$deb_docs/README.md"
for kind in tar deb; do
  case "$kind" in
    tar) app="$scratch/tar/separately" ;;
    deb) app="$scratch/deb/usr/bin/separately" ;;
  esac
  cmp -- "$binary" "$app"
  test "$(stat -c %a -- "$app")" = 755
  (
    export HOME="$scratch/$kind-home"
    export XDG_DATA_HOME="$HOME/xdg"
    export SEPARATELY_HOME="$HOME/profiles"
    mkdir "$HOME"
    test "$("$app" --version)" = "separately $version"
    "$app" list > "$HOME/list"
    grep -Eq '^cursor[[:space:]]' "$HOME/list"
    "$app" add cursor archive-smoke
    "$app" plan cursor archive-smoke --json > "$HOME/plan.json"
    "$app" run cursor archive-smoke --dry-run --json > "$HOME/dry-run.json"
    cmp -- "$HOME/plan.json" "$HOME/dry-run.json"
    grep -Fq -- '--user-data-dir=' "$HOME/plan.json"
    entry="$(cat "$SEPARATELY_HOME/profiles/cursor/archive-smoke/linux-menu.path")"
    test "$(dirname "$entry")" = "$XDG_DATA_HOME/applications"
    grep -Fx -- 'StartupWMClass=separately-cursor-archive-smoke' "$entry"
    profile="$SEPARATELY_HOME/profiles/cursor/archive-smoke"
    printf '%s\n' 'profile-marker' > "$profile/data/receipt"
    cp -- "$SEPARATELY_HOME/profiles.json" "$HOME/catalog.before"
    moved="$HOME/separately-moved"
    mv -- "$app" "$moved"
    "$moved" wrapper-refresh cursor archive-smoke
    test "$(cat "$profile/linux-menu.path")" = "$entry"
    grep -Fx -- "TryExec=$moved" "$entry"
    grep -Fx -- 'profile-marker' "$profile/data/receipt"
    cmp -- "$SEPARATELY_HOME/profiles.json" "$HOME/catalog.before"
    "$moved" remove cursor archive-smoke --purge
    test ! -e "$entry"
    test ! -e "$SEPARATELY_HOME/profiles/cursor/archive-smoke"
  )
done
echo 'PASS: Linux tar.gz and deb inventory, version, license, README, executable, dry-run and moved-launcher repair match'
