#!/usr/bin/env bash
# Build native Linux artifacts from an already-built release binary.
set -euo pipefail
if [[ $# != 3 ]]; then
  echo 'usage: SOURCE_DATE_EPOCH=<commit-epoch> package-linux-x64.sh <version> <binary> <output-dir>' >&2
  exit 2
fi
version=$1
binary=$2
output=$3
if [[ ! $version =~ ^[0-9]+\.[0-9]+\.[0-9]+([.-][0-9A-Za-z.-]+)?$ ||
      ! ${SOURCE_DATE_EPOCH:-} =~ ^[0-9]+$ || ! -x $binary || ! -f $binary ]]; then
  echo 'expected a valid package version, source epoch, and executable file' >&2
  exit 2
fi
export SOURCE_DATE_EPOCH LC_ALL=C TZ=UTC
umask 022
here="$(cd -- "$(dirname -- "$0")" && pwd)"
depends="$(bash "$here/linux-x64-depends.sh" "$binary")"
mkdir -p -- "$output"
scratch="$(mktemp -d)"
trap 'rm -rf -- "$scratch"' EXIT
asset="separately-v${version}-x86_64-unknown-linux-gnu"
mkdir "$scratch/tar"
install -m 0755 -- "$binary" "$scratch/tar/separately"
install -m 0644 -- "$here/../LICENSE" "$scratch/tar/LICENSE"
install -m 0644 -- "$here/linux/README.md" "$scratch/tar/README.md"
tar --format=gnu --sort=name --owner=0 --group=0 --numeric-owner \
  --mtime="@$SOURCE_DATE_EPOCH" -C "$scratch/tar" -cf - LICENSE README.md separately \
  | gzip -n -9 > "$scratch/$asset.tar.gz"
root="$scratch/deb"
mkdir -p "$root/DEBIAN" "$root/usr/bin" "$root/usr/share/doc/separately"
install -m 0755 -- "$scratch/tar/separately" "$root/usr/bin/separately"
install -m 0644 -- "$scratch/tar/LICENSE" "$root/usr/share/doc/separately/copyright"
install -m 0644 -- "$scratch/tar/README.md" "$root/usr/share/doc/separately/README.md"
cat > "$root/DEBIAN/control" <<EOF
Package: separately
Version: ${version}
Section: utils
Priority: optional
Architecture: amd64
Depends: ${depends}
Maintainer: Shivam Mahajan <116661430+smresponsibilities@users.noreply.github.com>
Homepage: https://shivammahajan.com/separately/
Description: Run the same desktop app twice with separate logins.
 Recipe-driven desktop profile launcher.
EOF
find "$root" -exec touch -h -d "@$SOURCE_DATE_EPOCH" -- {} +
dpkg-deb --build --root-owner-group --threads-max=1 -Zxz -z6 "$root" "$scratch/$asset.deb"
mv -- "$scratch/$asset.tar.gz" "$scratch/$asset.deb" "$output/"
