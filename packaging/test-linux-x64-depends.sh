#!/usr/bin/env bash
# Exercise the readelf parser without depending on the runner's glibc version.
set -euo pipefail
here="$(cd -- "$(dirname -- "$0")" && pwd)"
temp="$(mktemp -d)"
trap 'rm -rf -- "$temp"' EXIT
: > "$temp/fixture-elf"
cat > "$temp/readelf" <<'READ_ELF'
#!/usr/bin/env bash
set -eu
case "$1" in
  -hW)
    if [[ $CASE == wrong-arch ]]; then
      printf '  Machine: ARM\n'
    else
      printf '  Machine: Advanced Micro Devices X86-64\n'
    fi
    ;;
  -dW)
    printf '  0x0001 (NEEDED) Shared library: [libc.so.6]\n'
    if [[ $CASE != no-gcc ]]; then printf '  0x0001 (NEEDED) Shared library: [libgcc_s.so.1]\n'; fi
    if [[ $CASE == unknown-library ]]; then printf '  0x0001 (NEEDED) Shared library: [libfuture.so.2]\n'; fi
    ;;
  -VW)
    printf "Version needs section '.gnu.version_r' contains 1 entry:\n"
    printf '  0x0030: Name: GLIBC_2.39 Flags: WEAK Version: 6\n'
    if [[ $CASE != weak-only ]]; then
      printf '  0x0050: Name: GLIBC_2.9 Flags: none Version: 3\n'
      printf '  0x0060: Name: GLIBC_2.34 Flags: none Version: 4\n'
    fi
    if [[ $CASE == unknown-version ]]; then printf '  0x0070: Name: GLIBC_PRIVATE Flags: none Version: 5\n'; fi
    ;;
  *) exit 3 ;;
esac
READ_ELF
chmod 755 "$temp/readelf"
run() { PATH="$temp:$PATH" CASE="$1" bash "$here/linux-x64-depends.sh" "$temp/fixture-elf"; }
test "$(run required)" = 'libc6 (>= 2.34), libgcc-s1'
test "$(run no-gcc)" = 'libc6 (>= 2.34)'
reject() {
  if run "$1" >"$temp/diagnostic" 2>&1; then
    echo "invalid fixture accepted: $1" >&2
    exit 1
  fi
  grep -Fq "$2" "$temp/diagnostic"
}
reject wrong-arch 'expected an x86-64 Linux release ELF'
reject unknown-library 'no Debian dependency mapping for ELF library libfuture.so.2'
reject unknown-version 'unsupported required glibc ELF version: GLIBC_PRIVATE'
reject weak-only 'release ELF does not declare a strong numeric glibc version'
echo '6 Linux release dependency parser checks passed'
