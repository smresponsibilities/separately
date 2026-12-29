#!/usr/bin/env bash
# Emit Debian dependencies for the x86-64 GNU/Linux release ELF.
set -euo pipefail
export LC_ALL=C
if [[ $# != 1 || ! -f $1 ]]; then
  echo 'usage: linux-x64-depends.sh <release ELF>' >&2
  exit 2
fi
binary=$1
elf_header="$(readelf -hW -- "$binary")"
if ! grep -Eq '^[[:space:]]*Machine:[[:space:]]+Advanced Micro Devices X86-64$' <<< "$elf_header"; then
  echo 'expected an x86-64 Linux release ELF' >&2
  exit 2
fi

needed="$(readelf -dW -- "$binary" | sed -n 's/^.*(NEEDED).*Shared library: \[\([^][]*\)\].*$/\1/p')"
libc=false
libgcc=false
while IFS= read -r library; do
  case "$library" in
    libc.so.6) libc=true ;;
    libgcc_s.so.1) libgcc=true ;;
    libdl.so.2|libm.so.6|libpthread.so.0|libresolv.so.2|librt.so.1|libutil.so.1) ;;
    *) printf 'no Debian dependency mapping for ELF library %q\n' "$library" >&2; exit 2 ;;
  esac
done <<< "$needed"
if [[ $libc != true ]]; then
  echo 'release ELF does not declare libc.so.6' >&2
  exit 2
fi

# Only version needs with strong references constrain the minimum runtime.
# Rust can emit weak imports for optional functions on newer glibc versions.
strong_versions="$(readelf -VW -- "$binary" | awk '
  /^Version needs section / { needs = 1; next }
  /^Version / { needs = 0 }
  needs {
    for (i = 1; i <= NF - 3; i++) {
      if ($i != "Name:" || $(i + 1) !~ /^GLIBC_/) continue
      if ($(i + 2) != "Flags:") exit 2
      if ($(i + 3) == "WEAK") continue
      if ($(i + 3) != "none" || $(i + 1) !~ /^GLIBC_[0-9]+\.[0-9]+(\.[0-9]+)?$/) {
        print "unsupported required glibc ELF version: " $(i + 1) > "/dev/stderr"
        exit 2
      }
      print substr($(i + 1), 7)
    }
  }
')"
if [[ -z $strong_versions ]]; then
  echo 'release ELF does not declare a strong numeric glibc version' >&2
  exit 2
fi
minimum="$(sort -Vu <<< "$strong_versions" | tail -n 1)"
printf 'libc6 (>= %s)' "$minimum"
if [[ $libgcc == true ]]; then printf ', libgcc-s1'; fi
printf '\n'
