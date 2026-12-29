#!/usr/bin/env bash
# Exercise the real v0.3.1 .deb without touching the host dpkg database.
set -euo pipefail
export LC_ALL=C
umask 077

if [[ $# != 7 && $# != 10 ]]; then
  echo 'usage: verify-linux-deb-lifecycle.sh <version> <source-sha> <archive.deb> <archive-sha256> <release-binary> <canary> <receipt.json> [<baseline-version> <baseline.deb> <baseline-sha256>]' >&2
  exit 2
fi
version=$1
source_commit=$2
archive="$(realpath -- "$3")"
expected_archive_sha=$4
binary="$(realpath -- "$5")"
canary="$(realpath -- "$6")"
receipt=$7
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ && $source_commit =~ ^[0-9a-f]{40}$ &&
   $expected_archive_sha =~ ^[0-9a-f]{64}$ &&
   "$(git rev-parse HEAD)" == "$source_commit" && -f $archive && -x $binary && -x $canary ]]
[[ ! -e $receipt && ! -L $receipt && -d $(dirname -- "$receipt") ]]
baseline_version=
baseline_archive=
baseline_sha=
if (( $# == 10 )); then
  baseline_version=$8
  baseline_archive="$(realpath -- "$9")"
  expected_baseline_sha=${10}
  # This migration includes the legacy Linux .desktop naming shipped in v0.3.0.
  [[ $baseline_version == 0.3.0 && $expected_baseline_sha =~ ^[0-9a-f]{64}$ &&
     -f $baseline_archive && $baseline_archive != "$archive" ]]
  dpkg --compare-versions "$baseline_version" lt "$version"
fi

ownership_mode=${SEPARATELY_DEB_OWNERSHIP_MODE:-user_namespace}
case "$ownership_mode" in
  user_namespace)
    installer=(unshare --user --map-root-user --)
    scratch="$(mktemp -d)"
    ;;
  hosted_alternate_root)
    # Some Ubuntu runners disallow unprivileged namespaces. Only a disposable
    # hosted runner may use sudo, and only against this fresh private root.
    [[ ${GITHUB_ACTIONS:-} == true && ${RUNNER_OS:-} == Linux && -d ${RUNNER_TEMP:-} ]]
    installer=(sudo -n --)
    scratch="$(mktemp -d --tmpdir="$RUNNER_TEMP" separately-deb-lifecycle.XXXXXXXX)"
    ;;
  *) exit 2 ;;
esac
verified=false
archive_sha=
binary_sha=
dependency_evidence=
stages=()
finish() {
  local code=$? temp joined=
  trap - EXIT
  set +e
  if [[ $ownership_mode == hosted_alternate_root && -d $scratch/dpkg-root ]]; then
    if ! sudo -n -- rm -rf -- "$scratch/dpkg-root"; then code=1; fi
  fi
  if ! rm -rf -- "$scratch"; then code=1; fi
  if (( code != 0 )); then verified=false; fi
  temp="$(mktemp -- "$(dirname -- "$receipt")/.linux-deb-receipt.XXXXXX")"
  if (( ${#stages[@]} )); then
    printf -v joined '"%s",' "${stages[@]}"
    joined=${joined%,}
  fi
  printf '{"schema":1,"sourceCommit":"%s","version":"%s","archiveSha256":"%s","binarySha256":"%s","dependencyEvidence":"%s","ownershipMode":"%s","baselineVersion":"%s","baselineArchiveSha256":"%s","verified":%s,"completed":[%s]}\n' \
    "$source_commit" "$version" "$archive_sha" "$binary_sha" "$dependency_evidence" "$ownership_mode" "$baseline_version" "$baseline_sha" "$verified" "$joined" > "$temp"
  # Install a new receipt only; never overwrite anyone else's file.
  if ! ln -- "$temp" "$receipt"; then code=1; fi
  rm -f -- "$temp"
  exit "$code"
}
trap finish EXIT

file_sha() { sha256sum -- "$1" | cut -d' ' -f1; }
archive_sha="$(file_sha "$archive")"
binary_sha="$(file_sha "$binary")"
if [[ $archive_sha != "$expected_archive_sha" ]]; then
  echo 'Linux .deb checksum did not match the expected archive' >&2
  exit 3
fi
inspect_package() {
  local deb=$1 series=$2
  [[ "$(dpkg-deb -f "$deb" Package)" == separately &&
     "$(dpkg-deb -f "$deb" Version)" == "$series" &&
     "$(dpkg-deb -f "$deb" Architecture)" == amd64 ]]
  # Reject maintainer scripts, triggers and an unexpected payload before dpkg.
  dpkg-deb --ctrl-tarfile "$deb" | tar -tf - | sed '/\/$/d' | sort > "$scratch/control-files"
  printf '%s\n' ./control | diff - "$scratch/control-files"
  dpkg-deb --fsys-tarfile "$deb" | tar -tf - | sed '/\/$/d' | sort > "$scratch/payload-files"
  printf '%s\n' ./usr/bin/separately ./usr/share/doc/separately/README.md ./usr/share/doc/separately/copyright | diff - "$scratch/payload-files"
}
inspect_package "$archive" "$version"
[[ "$("$binary" --version)" == "separately $version" ]]
stages+=(verified_archive)
if [[ -n $baseline_archive ]]; then
  baseline_sha="$(file_sha "$baseline_archive")"
  if [[ $baseline_sha != "$expected_baseline_sha" ]]; then
    echo 'Published baseline .deb checksum did not match the expected archive' >&2
    exit 3
  fi
  inspect_package "$baseline_archive" "$baseline_version"
  dpkg-deb -x "$baseline_archive" "$scratch/baseline"
  baseline_bin_sha="$(file_sha "$scratch/baseline/usr/bin/separately")"
  stages+=(verified_published_baseline)
fi

root="$scratch/dpkg-root"
admindir="$root/var/lib/dpkg"
installed="$root/usr/bin/separately"
export HOME="$scratch/home" XDG_CONFIG_HOME="$scratch/config" XDG_DATA_HOME="$scratch/xdg"
export XDG_CACHE_HOME="$scratch/cache" SEPARATELY_HOME="$scratch/store"
export SEPARATELY_RECIPES_DIR="$scratch/recipes"
mkdir -p "$admindir"/{info,updates} "$HOME" "$SEPARATELY_RECIPES_DIR" "$scratch/vendor-bin"
# The published legacy binary does not load local recipe overrides. Install
# only the test canary's executable name in this process's disposable PATH.
ln -s -- "$canary" "$scratch/vendor-bin/cursor"
export PATH="$scratch/vendor-bin:$PATH"
unset DPKG_ROOT DPKG_ADMINDIR DPKG_FORCE
# dpkg checks real versions through a disposable database containing only
# the host runtime dependencies of this ELF. Do not force dependencies.
deps=(libc6:amd64)
if [[ "$(dpkg-deb -f "$archive" Depends)" == *libgcc-s1* ]] ||
   { [[ -n $baseline_archive ]] && [[ "$(dpkg-deb -f "$baseline_archive" Depends)" == *libgcc-s1* ]]; }; then
  deps+=(libgcc-s1:amd64)
fi
if [[ -z ${SEPARATELY_DEB_RUNTIME_ARCHIVES:-} ]]; then
  for dependency in "${deps[@]}"; do
    [[ "$(dpkg-query -W -f='${Status}' "$dependency")" == 'install ok installed' ]]
    dpkg-query -W -f='Package: ${Package}\nStatus: ${Status}\nVersion: ${Version}\nArchitecture: ${Architecture}\nDescription: native runtime dependency\nMaintainer: Debian\n\n' \
      "$dependency" >> "$admindir/status"
  done
  dependency_evidence=host_dpkg_status
else
  # Stripped local Debian images can omit the dpkg database. Accept their
  # published runtime .deb metadata only if its ELF is byte-identical to the
  # library actually selected by this release binary's native loader.
  ldd "$binary" > "$scratch/loaded-libraries"
  for dependency in "${deps[@]}"; do
    package=${dependency%:*}
    runtime_deb="$SEPARATELY_DEB_RUNTIME_ARCHIVES/$package.deb"
    case "$package" in
      libc6) library=libc.so.6 ;;
      libgcc-s1) library=libgcc_s.so.1 ;;
      *) exit 2 ;;
    esac
    [[ "$(dpkg-deb -f "$runtime_deb" Package)" == "$package" &&
       "$(dpkg-deb -f "$runtime_deb" Architecture)" == amd64 ]]
    dep_version="$(dpkg-deb -f "$runtime_deb" Version)"
    loaded="$(awk -v library="$library" '$1 == library && $2 == "=>" {print $3}' "$scratch/loaded-libraries")"
    runtime_root="$scratch/runtime-$package"
    mkdir "$runtime_root"
    dpkg-deb -x "$runtime_deb" "$runtime_root"
    mapfile -t shipped < <(find "$runtime_root" -type f -name "$library")
    [[ "$dep_version" =~ ^[0-9A-Za-z.+:~-]+$ && -f $loaded && ${#shipped[@]} == 1 ]]
    cmp -- "$loaded" "${shipped[0]}"
    printf 'Package: %s\nStatus: install ok installed\nVersion: %s\nArchitecture: amd64\nDescription: exact loaded runtime verified\nMaintainer: Debian\n\n' \
      "$package" "$dep_version" >> "$admindir/status"
  done
  dependency_evidence=byte_matched_runtime_packages
fi
for dependency in "${deps[@]}"; do
  touch "$admindir/info/${dependency%:*}.list"
done
db() { "${installer[@]}" dpkg --root="$root" --admindir="$admindir" --log="$scratch/dpkg.log" "$@"; }
installed_version() { "${installer[@]}" dpkg-query --admindir="$admindir" -W -f='${Status} ${Version}' separately; }
install_exact() {
  local deb=${1:-$archive} want_version=${2:-$version} want_sha=${3:-$binary_sha}
  db --install "$deb"
  [[ "$(installed_version)" == "install ok installed $want_version" &&
     "$(file_sha "$installed")" == "$want_sha" &&
     "$("${installer[@]}" stat -c '%u:%g:%a' -- "$installed")" == 0:0:755 &&
     "$("$installed" --version)" == "separately $want_version" ]]
}
purge_exact() {
  db --purge separately
  [[ ! -e $installed ]]
  if installed_version > /dev/null 2>&1; then
    echo 'dpkg still lists Separately after purge' >&2
    return 1
  fi
}
cat > "$SEPARATELY_RECIPES_DIR/cursor.yaml" <<EOF_RECIPE
schema: 1
id: cursor
name: Cursor native package canary
status: untested
oauth_mode: none
detect:
  linux: [$canary]
executables:
  linux: [$canary]
args: [--user-data-dir={profile_dir}]
verification:
  tier: untested
  verified_os: []
  last_verified: null
EOF_RECIPE

if [[ -n $baseline_archive ]]; then
  install_exact "$baseline_archive" "$baseline_version" "$baseline_bin_sha"
  stages+=(installed_published_baseline)
else
  install_exact
  stages+=(installed_exact_binary)
fi
for profile in alpha beta; do
  badge=blue
  if [[ $profile == beta ]]; then badge=green; fi
  "$installed" add cursor "$profile" --badge "$badge"
  "$installed" plan cursor "$profile" --json > "$scratch/plan-$profile"
  chosen="$(jq -er '.binary' "$scratch/plan-$profile")"
  # The old plan reports a bare executable, while the current plan is pinned.
  if [[ $chosen == cursor ]]; then chosen="$(command -v cursor)"; fi
  [[ "$(realpath -- "$chosen")" == "$canary" ]]
  data="$SEPARATELY_HOME/profiles/cursor/$profile/data"
  printf '{"fixture":"%s"}\n' "$profile" > "$data/settings.json"
  CANARY_HOLD_MS=0 CANARY_TOKEN="first-$profile" "$installed" run cursor "$profile"
  grep -Fx -- "first-$profile" "$data/token.txt"
  cp -- "$data/settings.json" "$scratch/settings-$profile"
  if [[ -n $baseline_archive ]]; then
    cp -- "$XDG_DATA_HOME/applications/separately-cursor-$profile.desktop" "$scratch/legacy-$profile"
    cp -- "$SEPARATELY_HOME/profiles/cursor/$profile/icon.svg" "$scratch/legacy-icon-$profile"
    [[ ! -e $SEPARATELY_HOME/profiles/cursor/$profile/icon.png ]]
  fi
done
stages+=(ran_two_distinct_profiles)
cp -- "$SEPARATELY_HOME/profiles.json" "$scratch/catalog"

native_reopen() {
  local profile=$1 phase=$2 home entry data expected
  home="$SEPARATELY_HOME/profiles/cursor/$profile"
  data="$home/data"
  expected="$phase-$profile"
  entry=${3:-}
  if [[ -z $entry ]]; then entry="$(cat -- "$home/linux-menu.path")"; fi
  [[ "$(dirname -- "$entry")" == "$XDG_DATA_HOME/applications" ]]
  grep -Fx -- "TryExec=$installed" "$entry"
  if [[ $phase == migrated ]]; then
    SEPARATELY_HOME="$scratch/wrong-store" SEPARATELY_RECIPES_DIR="$scratch/wrong-recipes" \
      CANARY_HOLD_MS=0 CANARY_TOKEN="$expected" gio launch "$entry"
  else
    CANARY_HOLD_MS=0 CANARY_TOKEN="$expected" gio launch "$entry"
  fi
  for _ in {1..150}; do
    if grep -qFx -- "$expected" "$data/token.txt" && [[ ! -e $data/lock && ! -e $home/lock ]]; then
      cmp -- "$scratch/settings-$profile" "$data/settings.json"
      return
    fi
    sleep 0.05
  done
  printf 'native launcher never reopened %s from %s\n' "$profile" "$phase" >&2
  return 1
}
profiles_preserved() {
  cmp -- "$scratch/catalog" "$SEPARATELY_HOME/profiles.json"
  local profile phase=$1 home path
  for profile in alpha beta; do
    home="$SEPARATELY_HOME/profiles/cursor/$profile"
    cmp -- "$scratch/settings-$profile" "$home/data/settings.json"
    grep -qFx -- "$phase-$profile" "$home/data/token.txt"
    cmp -- "$scratch/launcher-path-$profile" "$home/linux-menu.path"
    path="$(cat -- "$home/linux-menu.path")"
    cmp -- "$scratch/launcher-$profile" "$path"
  done
}

if [[ -n $baseline_archive ]]; then
  for profile in alpha beta; do
    native_reopen "$profile" old "$XDG_DATA_HOME/applications/separately-cursor-$profile.desktop"
  done
  stages+=(reopened_published_launchers)
  install_exact
  stages+=(upgraded_in_place)
  cmp -- "$scratch/catalog" "$SEPARATELY_HOME/profiles.json"
  for profile in alpha beta; do
    legacy="$XDG_DATA_HOME/applications/separately-cursor-$profile.desktop"
    cmp -- "$scratch/legacy-$profile" "$legacy"
    native_reopen "$profile" upgraded "$legacy"
  done
  stages+=(reopened_legacy_launchers_after_upgrade)
  for profile in alpha beta; do
    "$installed" wrapper-refresh cursor "$profile"
    cmp -- "$scratch/legacy-$profile" "$XDG_DATA_HOME/applications/separately-cursor-$profile.desktop"
    cmp -- "$scratch/legacy-icon-$profile" "$SEPARATELY_HOME/profiles/cursor/$profile/icon.svg"
    native_reopen "$profile" migrated
  done
  [[ "$(file_sha "$SEPARATELY_HOME/profiles/cursor/alpha/icon.png")" != "$(file_sha "$SEPARATELY_HOME/profiles/cursor/beta/icon.png")" ]]
  [[ ! -e $scratch/wrong-store && ! -e $scratch/wrong-recipes ]]
  cmp -- "$scratch/catalog" "$SEPARATELY_HOME/profiles.json"
  stages+=(refreshed_owned_launchers_and_preserved_legacy)
fi
for profile in alpha beta; do
  cp -- "$SEPARATELY_HOME/profiles/cursor/$profile/linux-menu.path" "$scratch/launcher-path-$profile"
  cp -- "$(cat -- "$scratch/launcher-path-$profile")" "$scratch/launcher-$profile"
done
native_reopen alpha menu
native_reopen beta menu
stages+=(reopened_both_native_launchers)
purge_exact
profiles_preserved menu
stages+=(uninstalled_and_preserved_both)
install_exact
native_reopen alpha reinstalled
native_reopen beta reinstalled
stages+=(reinstalled_and_reopened_both)
purge_exact
profiles_preserved reinstalled
stages+=(final_purge_preserved_both)
verified=true
echo 'PASS: exact Linux .deb install, native two-profile reopen, uninstall and reinstall preserve both profiles'
