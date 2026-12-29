# SEP-043 — Release checklist

This is the release runbook for Separately. It covers the physical
acceptance matrix before tagging, code-signing policy, and the exact
tag-and-release sequence.

## Verification tiers

Every recipe records a `verification` tier and evidence OSes. The tiers are:

- `untested`: no verification evidence; `verified_os: []` and `last_verified: null`.
- `ci_canary`: the canary integration suite passed in CI on the listed OSes.
- `ci_real_app`: a real-app E2E suite passed in CI on the listed OSes.
- `physical_verified`: the physical-machine checklist passed and its evidence is recorded in `docs/verification/`.

CI can promote a recipe to `ci_canary` or `ci_real_app`, but CI never promotes a recipe to `physical_verified`. Keep exact third-party app versions in verification evidence logs, never in recipe YAML.

## v0.3.0 release decisions

- **Package formats:** Homebrew **Formula** (not Cask; Separately is a
  cross-platform CLI), WinGet, Scoop, and AUR, plus Linux `.deb` + `.tar.gz`.
  AppImage is deferred for `v0.3.0`.
- **Unsigned disclosure:** `v0.3.0` ships unsigned, backed by `SHA256SUMS.txt`
  and a CycloneDX 1.6 SBOM. SignPath Foundation requires an already-released
  public project before enrollment; see
  [docs/code-signing-policy.md](code-signing-policy.md).
- **Verification tiers:** `v0.3.0` ships with VS Code at `ci_real_app` across
  Windows, Linux, and macOS. GitHub-hosted Windows checks are recorded in
  [docs/verification/2026-12-windows-ci.md](verification/2026-12-windows-ci.md)
  as supporting CI evidence only; no recipe is `physical_verified` yet.

### Linux x86-64 package acceptance

CI packages the same locked release binary twice, crossing a wall-clock
second and varying the caller's umask. Both tar.gz and .deb must match
byte-for-byte. Their timestamps use the Git commit epoch; ownership, modes,
and compression are fixed for the same toolchain. This is not a claim about
independently versioned compilers or compression tools.

The release workflow checks the exact Linux candidates before upload: inventory,
license and instructions, package name/version/architecture, executable bytes,
and an unpacked CLI profile lifecycle in a temporary home (`list`, `add`,
`plan`, `run --dry-run`, moved-binary `wrapper-refresh`, `remove --purge`).
Refresh must keep the menu ID and profile data. No system package is installed
and no vendor app or account is opened. This does not replace the physical
checks below or prove packaging on Windows/macOS.

The pull-request **Package lifecycle** workflow separately builds exact
unpublished v0.3.1 .deb and tar.gz archives. Its Linux lane rejects a changed
checksum, then installs the verified .deb into a fresh alternate `dpkg` root
using a private database seeded only with the host's actual runtime dependency
versions. No dependency checks are forced or host database modified. Package
ownership is exercised in a local user namespace or the disposable hosted
runner's alternate root; the packaged app itself always launches without
elevation. An image without dpkg status can use exact public runtime packages
only if their libraries byte-match what the native loader uses. It launches two canary
profiles from the installed CLI, reopens both through their real GIO desktop
entries, purges the package, reinstalls the same bytes, and confirms the same
profiles still reopen. The receipt keeps the source SHA and archive/binary
checksums. This is not a system package install, distribution-upgrade test,
desktop-shell pinning test, or vendor login.

The same job has a separate **v0.3.0 to v0.3.1 in-place upgrade** receipt.
It checks the published v0.3.0 release archive against its pinned GitHub
release SHA-256 and independently checks the release checksum file. It opens
two profiles from the old binary and original GIO launchers, upgrades the
same package database without removing the old package first, and reopens
both original launchers from the original store. It then exercises
`wrapper-refresh` so the refreshed launchers reopen the intended store even
with the wrong ambient store and recipes. Legacy profiles need no data or
config migration: refresh creates only the missing PNG from the recorded
badge, and the existing legacy launcher, SVG, catalog, and profile settings
stay unchanged. The receipt then covers package
purge and reinstall, plus a second successful reopen of both profiles.

## 1. Pre-tag: 10-minute physical acceptance matrix

Run this on real machines before creating a `v*.*.*` tag. Promote a recipe to
`physical_verified` only after its row passes and the evidence template in
[`docs/verification/README.md`](verification/README.md) is completed. Update
`verified_os` and `last_verified` from that record. The hosted Windows CI pass
in [docs/verification/2026-12-windows-ci.md](verification/2026-12-windows-ci.md)
is supporting CI evidence only and does not replace this matrix.

### Windows 11

Install [Cursor](https://cursor.com), [Discord](https://discord.com), and
Claude Desktop (MSIX build from the Microsoft Store or the official `claude.ai`
installer). On each row, run `separately add <app> work`, launch two profiles
with `separately run <app> work` and `separately run <app> home`, sign in to two
different accounts, and confirm separate data directories, separate taskbar
buttons/icons, and that closing one profile leaves the other running.

| App | Check | Pass criteria |
| --- | --- | --- |
| Cursor | `run` with `--user-data-dir` isolation, sign in twice | Two accounts stay signed in independently; two taskbar buttons with distinct profile badges; `separately diff cursor work` reports only changed shared files |
| Discord | `run` with `--user-data-dir` isolation, sign in twice | Two accounts stay signed in independently; updater does not clobber the second profile; two taskbar buttons |
| Claude Desktop (MSIX) | `run --stamp-windows` (or a recipe with `window_stamp: true`), sign in twice | Two windows carry the profile AUMID/icon; closing the first profile tears down its window within 1 s. **Job Object question:** run `separately run claude-desktop work --stamp-windows` while a second `home` profile is alive, then check whether the Claude MSIX process is still a member of the profile's Job Object (`QueryInformationJobObject(JobObjectBasicProcessIdList)` or inspect the window button after the launcher exits). If the MSIX process escaped the job, its taskbar button falls back to the default identity: record that result and only then add command-line window matching to the SEP-014 stamper |

Also confirm on Windows:

- `separately --version`, `separately list`, and `separately doctor` exit `0`.
- A `.lnk` shortcut created by `add` has its store-bound `Separately.StoreV1.<app>.<profile>.<store-id>` as its
  `PKEY_AppUserModel_ID` and `HKCU\Software\Classes\AppUserModelId\<recorded-id>`
  contains `DisplayName` and `IconUri`; `remove --purge` deletes the key.
- `separately run <app> work --stamp-windows` with `canary-app` exits cleanly
  and `remove --purge` removes the profile dir, shortcut and registry key.

### Unpublished Windows package lifecycle in CI

The Windows lane of the Package lifecycle workflow builds a v0.3.1 ZIP from the exact
pull-request head, using the same packaging script as the release job. It
uses the rendered Scoop manifest and a runner-local HTTP server, verifies
the installed executable against the ZIP, launches two canary profiles and
reopens both native shortcuts, then verifies Scoop uninstall removes the
binary and shims but preserves the catalog and both profiles' bytes.

A second Windows pass upgrades the checksum-pinned, published v0.3.0 ZIP
using ordinary `scoop update` against a disposable local manifest. It requires
Scoop to reject a deliberately modified candidate without changing the active
v0.3.0 package or either profile. After the real upgrade it removes the old
version with `scoop cleanup` and reopens both original Windows shortcuts using
only the candidate binary. Uninstall must still retain the catalog and both
profiles. The exact `windows-package-upgrade.json` is a separate gate; a fresh
install receipt cannot substitute for it.

The run uploads the unpublished ZIP, checksum and stage receipt. It tests
the Scoop user-scope installation only, not WinGet, SmartScreen, real vendor
logins, physical taskbars, or a GitHub Release. Require a completed receipt
with `verified: true` for the exact source SHA before counting it as a pass.

### Windows release binary and tray

Use the Windows zip downloaded from the release rehearsal in a browser so the
Mark-of-the-Web and SmartScreen path are exercised; record the OS build, date,
app versions, prompt/result, and evidence in the Windows 11 record described in
[`docs/verification/README.md`](verification/README.md).

- Run `separately --version` and `separately doctor` from the extracted release
  binary. Record any SmartScreen or Defender warning and whether the app can be
  launched after the documented prompt.
- Start `separately tray`, wait five seconds, and record `WorkingSet64` and
  `PrivateMemorySize64` in MB. The idle working set must remain below 30 MB.
  Repeat this measurement with the extracted release binary and label every
  figure with the binary build/version, target triple (for example
  `x86_64-pc-windows-msvc`), OS build, launch delay, and test conditions.
- Verify the tray menu opens and dismisses on outside click; Create, Launch,
  Purge, and Quit work; and running/stopped state and profile disk usage update.
- Exercise VS Code profile pin/relaunch, separate settings persistence, link/diff,
  and purge without changing the real profile or shared source. Test the OAuth
  first-run warning and its `ack-oauth` suppression. Record Cursor and Discord
  only if installed; otherwise mark them not installed/untested.
- For Claude Desktop MSIX, record whether its process stays in the profile Job
  Object and whether the stamped AUMID/icon persists after the launcher exits.
  Do not change the stamper unless the observed failure demonstrates it is needed.

### Linux (Wayland)

Use a Wayland session (GNOME 45+, KDE Plasma 6, or Sway) with
`bubblewrap`, `xdg-dbus-proxy`, `desktop-file-utils`, `dbus` installed.

| App | Check | Pass criteria |
| --- | --- | --- |
| Cursor | `add`, `run` (flag-only) and `run --sandbox` | Two windows open with separate user-data dirs; `--sandbox` hides `$HOME/.ssh` (`ENOENT`), the profile data dir is visible, and the app opens through the filtered D-Bus portal |
| Discord | `run --sandbox`, sign in twice | Sign-in completes through the host browser; the two profiles stay signed in independently; notification/portal access works; `doctor` exits `0` |
| Claude Desktop | `run --sandbox`, sign in twice | Claude opens its browser sign-in via the host default browser (`oauth_mode: custom-scheme`); no real `~/.config` leaks into the sandbox; taskbar/dock shows two entries (`StartupWMClass=separately-claude-desktop-<profile>`) |

Also confirm on Linux:

- `separately doctor` exits `0` on a normal desktop; with `bwrap` missing it
  exits `11` and names the distro fix.
- `separately run cursor work --sandbox --dry-run` shows the `bwrap` argv with
  `--tmpfs` masks and the profile bind.
- `xdg-dbus-proxy` dies with the app; a linked config file under `/home`
  survives a restart and a deleted source does not make `bwrap` abort.

### macOS (optional smoke, complements CI)

On a Mac, run `separately add cursor work` and open the wrapper reported by
`separately plan cursor work --json`. Sign in to a second account and confirm
two Dock icons. Close it, then use `separately wrapper-refresh cursor work`
from a moved CLI and reopen the same registered wrapper. Check that it still
opens the existing account and that removing the profile removes only its
registered wrapper. For a legacy profile, verify refresh returned a new
wrapper without removing the old one; replace any old pinned shortcut by
hand. Check a Mac App Store build (with `Contents/_MASReceipt/receipt`) is
refused with exit `20`.

### macOS MSIX note

The Claude Desktop MSIX result on physical Windows 11 is the only item still
pending for SEP-014: keep the observation in `ROADMAP.md`; only extend the
window stamper with command-line process matching if the MSIX process actually
escapes the Job Object and drops its taskbar identity.

## 2. SignPath Foundation OSS code-signing onboarding (post-v0.3.0)

SignPath Foundation requires an already-released public project, so Separately
applies to the free [SignPath Foundation](https://signpath.org/) OSS program
only after the first public release exists. `v0.3.0` is disclosed as unsigned
in its release notes and backed by `SHA256SUMS.txt` plus a CycloneDX 1.6 SBOM;
see [code-signing-policy.md](code-signing-policy.md). The steps below cover the
release after `v0.3.0`.

1. Apply at <https://signpath.org/apply> with the repository
   `smresponsibilities/separately`, the MIT license, and the GitHub Actions
   workflow `.github/workflows/release.yml` as the build source.
2. After approval, install the **SignPath GitHub App** on the repository and
   add the secrets `SIGNPATH_API_TOKEN` and `SIGNPATH_ORGANIZATION_ID` to the
   repository (Settings → Secrets and variables → Actions).
3. Create a SignPath project for `separately` with a `release-signing` policy
   and the artifact configuration matching the release asset
   `separately-v*-x86_64-pc-windows-msvc.zip` (or the unpacked
   `separately.exe`). Signing must happen on the Windows build after
   `cargo build --release` and before `Compress-Archive`, using the official
   `signpath/github-action-submit-signing-request` action with
   `wait-for-completion: true`.
4. Verify every signature with
   `Get-AuthenticodeSignature separately.exe` (Status `Valid`, signer
   `SignPath Foundation`) in the release workflow and keep the certificate
   subject in the release notes.
5. SmartScreen reputation builds over time; do not announce a release until the
   signed binary has been downloaded and run a few times from a clean Windows
   11 VM. WinGet/Scoop manifests may be submitted before reputation fully
   settles, but keep the signature valid on every published asset.
6. Never sign locally with a self-signed certificate for releases; once
   enrolled, unsigned builds stay rehearsal-only.

## 3. Tag-and-release sequence

1. Make sure `main` is green on all four CI checks (`fmt`, `ubuntu-latest`,
   `windows-latest`, `macos-latest`) and all required real-app E2E OS jobs pass.
   Record physical acceptance evidence using the verification template before
   promoting a recipe to `physical_verified`; CI cannot make that promotion.
2. Run the release rehearsal from `main` (or the release PR branch) with
   **Actions → release → Run workflow** (`rehearsal: true`, `version: 0.3.0`).
   Confirm in the `assemble` job summary:
   - `targets_complete: true` (all four targets: Windows x64 zip, Linux x64
     tar.gz + deb, macOS arm64 tar.gz, macOS x64 tar.gz);
   - every target's stripped binary is under 10 MB;
   - `sbom.cdx.json` is CycloneDX `1.6`;
   - license evidence passed for every locked runtime dependency;
   - `validate-homebrew`, `validate-scoop`, and `validate-winget` passed
     (an expected non-fatal WinGet warning code `0x8A150028` is allowlisted
     only by message).
   Re-run any target that a runner capacity drop cancelled before retrying the
   rehearsal.
3. Bump the version in `Cargo.toml` (or let the release workflow stamp it from
   the tag; the tag is authoritative), run `cargo fmt --all -- --check`,
   `cargo clippy --workspace --all-targets -- -D warnings`,
   `cargo test --workspace`, and `cargo run --quiet -- docs-gen --check --out .`.
4. Update `docs/generated/compatibility.md` and `site/separately/` with
   `separately docs-gen --out .` if recipes changed, and commit the result.
5. Tag and push from a clean `main`:
   ```sh
   git switch main
   git pull
   git tag -a v0.3.0 -m "Separately v0.3.0"
   git push origin v0.3.0
   ```
6. Watch the `release` workflow triggered by the tag. On a tag release the
   `assemble` job fails closed if `targets_complete != true`, so a missing
   macOS runner never publishes a partial release. Verify the published GitHub
   Release contains exactly:
   - `separately-v0.3.0-x86_64-pc-windows-msvc.zip`
   - `separately-v0.3.0-x86_64-unknown-linux-gnu.tar.gz`
   - `separately-v0.3.0-x86_64-unknown-linux-gnu.deb`
   - `separately-v0.3.0-aarch64-apple-darwin.tar.gz`
   - `separately-v0.3.0-x86_64-apple-darwin.tar.gz`
   - `SHA256SUMS.txt` (LF)
   - `sbom.cdx.json` (CycloneDX 1.6)
7. Render and publish the package-manager manifests from the tagged release:
   ```sh
   version=0.3.0
   # Render from the tagged SHA256SUMS.txt into packaging/rendered/
   bash packaging/render.sh "$version" dist/SHA256SUMS.txt packaging/rendered --strict
   ```
   - **WinGet:** submit `packaging/rendered/winget/` to
     `microsoft/winget-pkgs` under `manifests/s/smresponsibilities/Separately/<version>/`.
   - **Scoop:** update the `separately` bucket manifest with
     `packaging/rendered/scoop/separately.json`.
   - **Homebrew:** update the tap formula with
     `packaging/rendered/homebrew/separately.rb`.
   - **AUR:** update `PKGBUILD` from `packaging/rendered/aur/PKGBUILD` and
     regenerate `.SRCINFO`.
8. Verify the release from a clean machine: download `SHA256SUMS.txt`,
   check every asset hash, extract the archive for the OS, run
   `separately --version`, `separately doctor`, and
   `separately docs-gen --check --out <checkout>`.
9. Announce with the release notes, SHA-256 checksums, SBOM link, and the
   Windows binary (disclosed unsigned for `v0.3.0`; signed after SignPath
   enrollment). Post-release, record any physical-test findings in
   `ROADMAP.md` and open follow-up PRs rather than editing a published tag.
