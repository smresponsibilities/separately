# Separately — Engineering Plan

Run the same desktop app twice with separate logins and separate taskbar/dock identity on Windows, Linux, and macOS. Recipe-driven, CLI-first, no account, no telemetry.

## Product invariant

Separately touches `$HOME`, `%APPDATA%`, shortcuts, and OS shell state. It therefore never trades correctness for convenience:

- **Never silently downgrade isolation.** If a recipe needs `bwrap` and `bwrap` cannot run, abort. Launching the bare app would open the primary account.
- **Never leave half-made state.** `add`, `remove`, and `link` either complete or roll back; a corrupt store is backed up, never overwritten.
- **Always machine-readable failure.** Every failure maps to one exit code and one remediation line (see [docs/failure-model.md](docs/failure-model.md)).

## Architecture target

| Crate | Owns | Must not |
| --- | --- | --- |
| `separately-core` | Profile state store, transaction/rollback engine, launch planning, error + exit-code taxonomy | Contain OS-specific code, print, or call `exit` |
| `separately-recipes` | Schema-v1 model, parser, validation, builtin recipes, JSON Schema export | Know about profiles or the filesystem layout |
| `separately-platform` | Windows `.lnk`/AUMID/registry, Linux `bwrap` + `.desktop` + `xdg-dbus-proxy`, macOS wrapper `.app`, badged icon generation | Decide policy or safety rules |
| `separately-cli` | Argument parsing, text/JSON output, exit-code mapping; produces the `separately` binary | Reimplement logic that belongs in core |
| `separately-tray` (M4) | Thin tray UI over the same core API | Have its own launch path |

Rules that keep the split honest:

- One launch path. The CLI, the tray, and generated shortcuts all resolve to the same core call, so a bug fixed once is fixed everywhere.
- Deterministic output. Ordered maps (`BTreeMap`) only, no timestamps, no locale-dependent formatting, no host paths outside the plan's declared fields. Same input ⇒ identical `plan --dry-run` bytes.
- The binary stays named `separately`. `.desktop` `Exec=`, `.bat`, wrapper `.app` launchers, and every doc reference `separately run ...`, so the workspace split is internal only.

## Milestone 0 — Core engine, schema-v1 recipes, dry-run CLI (`v0.0.1`)

Ship a deterministic planner that validates recipes and prints exact launch plans without touching the host.

| ID | Scope | Acceptance |
| --- | --- | --- |
| **SEP-001** | Workspace scaffold (`core`, `recipes`, `platform`, `cli`) + CI (`fmt`, `clippy -D warnings`, `test` on Win/Linux/macOS) | Green matrix on `windows-latest`, `ubuntu-latest`, `macos-latest`; release binary under 10 MB |
| **SEP-002** | `recipe-v1` schema (YAML/JSON) with recipe identity, launch fields, support status, and required four-tier `verification` evidence (`untested`, `ci_canary`, `ci_real_app`, `physical_verified`) | Invalid recipe fails with the exact field path and line; `verification` requires valid OS/date metadata, with empty OSes and null date only for `untested`; CI never promotes to `physical_verified`; JSON Schema is exported for PR checks |
| **SEP-003** | Deterministic profile store (`profiles.json`, atomic write via temp file + rename, lockfile for concurrent runs) | Corrupt JSON triggers backup + structured error instead of overwrite; concurrent CLI runs serialize |
| **SEP-004** | Profile lifecycle CLI (`add`, `list`, `doctor`, `plan --dry-run`, `remove --purge`) | `--dry-run` emits a deterministic launch spec: binary path, args, env, mounts, shortcut target |
| **SEP-005** | Six supported seed recipes (`cursor`, `vscode`, `claude-desktop`, `discord`, `slack`, `telegram`) with explicit verification tiers + one explicit `unsupported` (`ms-teams`) | Every recipe's verification claim is backed by its listed CI or physical evidence; `separately add ms-teams work` refuses with reason and exit code `20` |

## Milestone 1 — Windows native isolation and taskbar identity (`v0.1.0`)

Win the Windows 10/11 lane first: zero binary copying, real taskbar separation.

| ID | Scope | Acceptance |
| --- | --- | --- |
| **SEP-010** | Binary resolver: registry uninstall keys, `%LOCALAPPDATA%`, `PATH`, and `Get-AppxPackage` cache for MSIX apps | Resolves deterministically or exits `10` (`BINARY_NOT_FOUND`) listing the paths it checked |
| **SEP-011** | Isolation launcher: `--user-data-dir`, isolated `APPDATA`/`LOCALAPPDATA`, optional per-profile `HTTP_PROXY`/`HTTPS_PROXY` | Two launches of the Chromium fixture give two PIDs and separate storage trees |
| **SEP-012** | Badged `.ico` generator: extract base icon, overlay corner dot/ring, pure Rust (`image` + `ico`) | Deterministic pixels for a given input icon + badge colour; cached per profile |
| **SEP-013** | `.lnk` generator setting `PKEY_AppUserModel_ID` (`{9F4C2855-9F79-4B39-A8D0-E1D42DE1D5F3}, 5`), `RelaunchCommand`, `RelaunchDisplayNameResource`, `RelaunchIconResource` | CI reads the `.lnk` through `IPropertyStore` and matches AUMID + relaunch metadata exactly |
| **SEP-014** | Window-stamper sidecar for MSIX/stubborn Electron apps: match PID command line, stamp AUMID + `WM_SETICON`, register `HKCU\Software\Classes\AppUserModelId\...`, exit with the profile | Closing the profile tears down the sidecar within 1 s, zero orphans |

## Milestone 2 — Linux `bwrap` engine and desktop integration (`v0.2.0`)

The polished "dual apps" engine, on unprivileged user namespaces instead of SUID Firejail.

| ID | Scope | Acceptance |
| --- | --- | --- |
| **SEP-020** | Preflight probe: `bwrap --version`, `xdg-dbus-proxy`, kernel `CONFIG_USER_NS`, Ubuntu AppArmor userns restriction | `doctor` names the restriction and the distro fix, or falls back to flag-only mode when the recipe allows it |
| **SEP-021** | `bwrap` builder: isolated fake `$HOME`, `--die-with-parent`, read-only `/usr` + `/etc`, selective Wayland/X11 socket, PipeWire audio, `/dev/dri`, `LANG` + fontconfig passthrough | Golden snapshots pin argument order; no real `~/.config` is reachable |
| **SEP-022** | Filtered session bus via `xdg-dbus-proxy` (`--filter`: `org.freedesktop.portal.Desktop`, `.Documents`, `.Notifications`) | Proxy dies with the app; file pickers and links open the host browser |
| **SEP-023** | `.desktop` + badged `.png`/`.svg` in `~/.local/share/applications/` with unique `StartupWMClass` / `--class` hints | `desktop-file-validate` clean; the per-profile class is a hint only — stock VS Code keeps a shared `code` WM_CLASS because Electron derives it from its app name and ignores `--class` (electron/electron#45866), so dock separation is not claimed for Electron recipes and their Linux evidence is session and filesystem isolation, not a separate icon |

## Milestone 3 — Selective config sync and OAuth guardrails (`v0.3.0`)

Fix the two UX breakages every existing cloner ignores.

| ID | Scope | Acceptance |
| --- | --- | --- |
| **SEP-030** | `separately link`: share whitelisted non-auth files (`settings.json`, `keybindings.json`, `.cursorrules`, `claude_desktop_config.json`), block auth/token/cookie paths | Sharing `Cookies`, `Local Storage`, `Session Storage`, `Keychain` fails hard without `--unsafe-allow-auth` |
| **SEP-031** | Drift inspector: `separately diff <app> <profile>` | Shows linked vs. diverged files without reading or printing secret values |
| **SEP-032** | OAuth redirect helper: detect custom URI schemes (`discord://`, `claude://`, `cursor://`), offer `--auth-browser-profile` or a single-instance pause before first login | The warning appears before the user clicks "Sign In", not after account #1 is hijacked |

## Milestone 4 — macOS soft-clones, tray UI, distribution (`v0.4.0`)

| ID | Scope | Acceptance |
| --- | --- | --- |
| **SEP-040** | macOS wrapper `.app`: distinct `CFBundleIdentifier`, tinted `.icns`, invokes the unmodified binary with isolated data flags; `_MASReceipt` apps skipped | Upstream updates never break the wrapper; Spotlight/Dock show two apps |
| **SEP-041** | Thin cross-platform tray: running profiles, disk usage per profile, Launch / Purge / Create | Idle RAM under 30 MB; every action calls the same core API as the CLI |
| **SEP-042** | Recipe-to-docs generator: compile `recipes/*.yaml` into `/separately/apps/<slug>/` + compatibility matrix | CI fails if the published matrix diverges from `recipes/` |
| **SEP-043** | Distribution: WinGet, Scoop, Homebrew **Formula** (cross-platform CLI formula, not Cask), AUR, `.deb` + `.tar.gz` (AppImage deferred for v0.3.0), disclosed unsigned `v0.3.0` with post-release SignPath Foundation OSS signing | Tagged release with LF SHA-256 checksums and CycloneDX 1.6 SBOM; OS-scoped physical verification (`verified_os: [windows]` for `physical_verified` apps; Linux/macOS stay `ci_real_app` until physical logs exist) |

## Milestone 5 — Intelligent app prober and empirical leak verifier (`v0.4.0`)

**Status: complete.** SEP-050 through SEP-055 are implemented and covered by
CI: read-only fingerprinting, sterile decoy-home verification, the bounded
Tier 1 → Tier 2 → Tier 3 strategy ladder, schema-v1 draft recipe emission with
local user recipes, OS-specific deep checks, structured secret-free reports and
NDJSON progress, and the real-app VS Code probe E2E lane. Read-only target
fingerprinting plus sterile decoy-home verification happen before recommending
an isolation strategy or emitting a local recipe. See
[docs/roadmap-v0.4.md](docs/roadmap-v0.4.md) for SEP-050 through SEP-055,
including the static fingerprint matrix, bounded escalation ladder, deliverables,
numbered substeps, tests, progress signals, and failure modes, and
[docs/probing-new-apps.md](docs/probing-new-apps.md) for usage.

## Scope kill gates

Enforced by the maintainer, written down so the decision is not relitigated.

- **Gate 1 — no binary patching on day 1.** If an app needs DLL/`dylib` injection or a broken code signature (MS Teams, Mac App Store containers), mark it `unsupported` in `recipes/` and move on. Never derail the architecture for the hardest 10%.
- **Gate 2 — SmartScreen/AV wall.** If unsigned GitHub `.exe` releases trigger heavy SmartScreen or Defender false positives after `v0.1.0`, do WinGet/Scoop plus SignPath signing *before* building a GUI. No UPX or injection-flavoured packing.
- **Gate 3 — traction check at `v0.2.0`** (Windows + Linux CLI shipped). Publish to `r/linux`, `r/windows11`, `r/cursor`, `r/ClaudeAI`, Show HN, with 10 verified recipes.
  - **Pass:** external PRs or issues asking for specific recipes, or reporting taskbar/Wayland edge cases → proceed to M3 and M4.
  - **Fail/pivot:** users only care about Cursor, Claude, and VS Code and ignore generic cloning → narrow the product and docs to multi-account AI/dev workspace profiles, where config sync is the killer feature, instead of maintaining 50 fragile consumer chat recipes.

## Recipe verification tiers

Every `recipe-v1` recipe has a required `verification` block with one of these exact tiers:

- `untested`: no verification evidence; `verified_os: []` and `last_verified: null`.
- `ci_canary`: the canary integration checks pass in CI on each OS listed in `verified_os`.
- `ci_real_app`: the official real-app E2E suite passes in CI on each OS listed in `verified_os`.
- `physical_verified`: the physical-machine checklist passes and its evidence is recorded in `docs/verification/`.

`last_verified` is `YYYY-MM` for verified tiers. Exact third-party app versions belong in verification evidence logs, never in `recipes/*.yaml`. CI may promote recipes to `ci_canary` or `ci_real_app`; CI never promotes a recipe to `physical_verified`.

## Release gate

A release tag requires the CI/schema, canary, real-app E2E, OS artifact, and physical machine checks to pass, with physical evidence recorded. See [docs/testing.md](docs/testing.md) and [docs/release-checklist.md](docs/release-checklist.md).

## v0.3.0 release decisions

- **Package formats:** Homebrew **Formula** (not Cask; Separately is a cross-platform CLI), WinGet, Scoop, and AUR, with Linux `.deb` + `.tar.gz`. AppImage is deferred for `v0.3.0`.
- **Signing:** `v0.3.0` ships as a disclosed **unsigned** release backed by `SHA256SUMS.txt` and a CycloneDX 1.6 SBOM. SignPath Foundation requires an already-released public project before enrollment; provenance and the post-`v0.3.0` signing plan live in [docs/code-signing-policy.md](docs/code-signing-policy.md).
- **Verification tiers:** `v0.3.0` ships with VS Code at `ci_real_app` for `verified_os: [windows, linux, macos]`. The GitHub-hosted Windows checks in [docs/verification/2026-12-windows-ci.md](docs/verification/2026-12-windows-ci.md) are supporting CI evidence only — not a physical Windows 11 pass — so no recipe is `physical_verified` yet; promote only after real-hardware evidence is recorded.

## v0.3.1 maintenance gates

- Implemented in the v0.3.1 draft: one native path expansion for plan, launch
  and probe, including nested Windows suffixes and UNC profile roots. Fixed
  argument text and unrelated URLs remain unchanged.
- Implemented in the v0.3.1 draft: a non-purge removal never makes its retained
  data eligible for deletion by `add`. Portable CLI regressions cover existing
  data and a dangling link; reuse of the same name requires moving the old data
  or choosing a new profile name. No automatic reattachment of old account data.
- If a purge cannot move a profile to quarantine (for example, the parent
  directory is read-only), restore the catalog without touching the native
  launcher. Linux exercises failed purge, reopen through the same desktop
  entry, and successful retry. Cleanup on success uses the moved profile's
  ownership receipt, not an unverified replacement at the original path.
- SEP-014: new Windows `.lnk` files and AppUserModelIDs are scoped to the
  registered store; the shortcut records the real CLI and both configuration
  roots. Windows cleanup requires the exact owned marker; existing shared
  legacy keys are not migrated or deleted. Physical taskbar pinning stays
  separate from shortcut and registry validation.
- SEP-023: Linux menu files are published only after profile commit, use
  distinct store-bound names, and point to the registered CLI, store, recipes
  and final icon. Removal targets only the recorded identical entry; no
  legacy menu or another store's entry is overwritten or deleted. Explicit
  `wrapper-refresh` repairs a moved CLI without changing a verified desktop
  entry ID, or installs a new owned entry for a legacy profile; data and badges
  are not rewritten.
- Existing fixture setup isolates the temporary macOS launcher directory, XDG
  data and APPDATA. Native Windows tests still create and remove test-owned
  HKCU AUMID registration keys. Do not call that a registry sandbox.
- SEP-040: new macOS wrappers pin the creating store and recipe directory,
  and their bundle identities do not collide between same-named profiles in
  different stores. Removal verifies the owned bundle; an occupied path is
  never overwritten. A moved CLI fails closed rather than invoking a
  same-named executable from `PATH`. `wrapper-refresh` repairs moved paths
  in place or installs a new owned wrapper for a legacy profile without
  recreating the profile. Exact native wrapper launch and distinct Finder/Dock
  identities remain gates.
  See [release checklist](docs/release-checklist.md) for the platform evidence
  required before tagging.

## Current state against this plan

Milestone 0 (`v0.0.1`) is closed: SEP-001 through SEP-005 are implemented and covered by CI on Windows, Linux and macOS. Honest gap list, so the next ticket starts from facts:

| Plan item | Today |
| --- | --- |
| Workspace split (SEP-001) | One versioned crate: root package `separately` (`src/lib.rs` + `src/main.rs`) plus a `publish = false` `fixtures/canary-app` workspace member, so `cargo build --release --bin separately`, `cargo install`, and release archives ship only `separately`; release profile uses `lto = "thin"`, `strip = true`, `codegen-units = 1` and CI asserts the stripped binary stays under 10 MB per target |
| Typed failures (SEP-002/004) | `Failure` enum with exit codes 10/11/12/13/20/21/30/31; `main` prints `error[CLASS]: detail` and a `hint:` line |
| Profile store (SEP-003) | `profiles.json` written by temp file + rename, under a stable OS-backed `store.lease` plus an atomically published `store.lock` compatibility marker; corrupt JSON is moved to `profiles.json.corrupt.<epoch>.bak` and reported |
| Transactions (SEP-003/004) | `add` reserves only a fresh directory under verified managed parents and does native setup under the per-profile lease, then merges the fresh catalog under the short store lease; rollback preserves unowned files |
| Purge blast radius | `remove --purge` checks the real store’s managed directory chain (exit `21` for a redirected or replaced root, app or profile), refuses live profiles (exit `30`), and recursively removes only the verified quarantined directory; nested symlink targets are preserved |
| Recipe verification (SEP-002/005) | 7 recipes validated strictly (field + line errors; required `status`, `oauth_mode`, `detect`, and `verification`): every bundled recipe starts `untested` with empty OS evidence/null date, and only VS Code is promoted — to `status: tested` and `verification.tier: ci_real_app` with `verified_os: [windows, linux, macos]` and `last_verified: 2026-12` — after its real-app E2E passed on all three lanes, with the run, version and platform caveats recorded in `docs/verification/vscode.md`. The hosted Windows release-bundle checks in `docs/verification/2026-12-windows-ci.md` are CI evidence only and do not promote any recipe to `physical_verified`. Four evidence tiers and the CI-never-promotes-physical rule are pinned by schema/parser tests; `schemas/recipe-v1.schema.json` is exported |
| Doctor and JSON plan (SEP-004) | `separately doctor` reports store, recipes and platform prerequisites (exit 0 / 11 / 12 / 13); `plan <app> <profile> [--json]` and `run --dry-run --json` emit one deterministic JSON line, pinned by a golden test |
| Canary harness (Layer 2) | `canary-app` fixture (single-instance `lock`, `token.txt`, `settings.json` echo) driven by `tests/canary.rs`: same-dir collision, two concurrent profiles with distinct PIDs, purge refused (`30`) while running, purge leaves the other profile intact |
| Binary resolution (SEP-010) | Windows: `--binary-path` -> App Paths / Uninstall registry -> `detect`/`executables` under `%LOCALAPPDATA%`/`%ProgramFiles%` (highest Squirrel `app-*` first) -> MSIX `InstallLocation` -> `PATH`; other OSes: candidates + `PATH`; a miss exits `10` listing the checked paths; VS Code starts also refuse `VSCODE_PORTABLE`, `VSCODE_APPDATA`, or `VSCODE_DEV`, or a portable-layout `data`/`code-portable-data` marker beside the resolved executable, with exit `11` before launch so portable data is never changed (pinned by `tests/cli.rs` and the E2E pre-launch refusal) |
| Windows isolation (SEP-011) | `add --proxy <url>` stored in `profiles.json` and injected as `HTTP_PROXY`/`HTTPS_PROXY`; `run` locks with its own pid and holds a kill-on-close job object, waiting for it to empty before unlocking |
| Badged `.ico` (SEP-012) | pure-Rust 16/32/48/256 DIB `.ico` with a corner badge; `--badge` takes named colours or `#RRGGBB`; written into the staged profile dir |
| Windows identity (SEP-013/014) | native `.lnk` via `IShellLinkW` + `IPropertyStore` (AUMID `Separately.<app>.<profile>`, relaunch command/name/icon) + `IPersistFile`, staged in `add` and removed by `remove`; `add` registers `HKCU\Software\Classes\AppUserModelId\Separately.<app>.<profile>` (DisplayName + IconUri) and `remove` deletes it; on Windows `run` starts an in-process window stamper (also forced by `--stamp-windows`, or opted into with `window_stamp: true` in a recipe): it polls the job object's PID list (`JobObjectBasicProcessIdList`), matches top-level windows by owning PID, stamps `PKEY_AppUserModel_ID` via `SHGetPropertyStoreForWindow` and `WM_SETICON` via `SendMessageTimeoutW`, and joins after the job object empties (so `DestroyIcon` only runs once every window is gone) — zero DLL injection. Pending a physical Windows 11 test against Claude Desktop MSIX: verify whether a shell-activated MSIX process stays in the job; add command-line window matching only if real-world testing shows it escapes |
| macOS wrappers (SEP-040) | Resolves system and per-user bundles, refuses `_MASReceipt/receipt`, and writes an app with an isolated store identity, separate badge icon and a launcher pinned to the installed CLI and recipe directory. `plan --json` reports the verified wrapper or `null` for an older or missing wrapper. Native `plutil`, direct wrapper launch and Finder/Dock evidence are separate gates. |
| Linux preflight (SEP-020) | `doctor` probes `bwrap`, `xdg-dbus-proxy` and `bwrap --ro-bind / / -- /bin/true`; a missing tool or restricted user namespaces is exit `11`, and `--sandbox` runs the same probe and fails closed before launching |
| Linux isolation (SEP-021) | `bwrap`: read-only `/`, then `--tmpfs` masks for `/home`, `/root`, `/tmp`, `/run`, plus `--dev`, `--proc`, `--die-with-parent`, `--new-session`; a profile fake `$HOME` with matching `HOME`/`XDG_*` vars; Wayland/X11/dri binds only when present; golden argv test and a real `ENOENT` probe against a host path |
| D-Bus proxy (SEP-022) | `xdg-dbus-proxy --filter --talk` for the desktop portals and notifications, started before the sandbox, readiness by socket connect, torn down and removed with the child |
| `.desktop` launcher (SEP-023) | Store-specific registered menu file with a badged PNG at the final data path. Real GIO launches two equal profile names from separate stores even under the wrong ambient store, and verifies a moved CLI fails closed; removal preserves other stores and legacy/altered files. The `StartupWMClass` hint is still app-dependent, so this does not certify distinct Linux taskbar icons. |
| Auth denylist (SEP-030) | `separately link` / `unlink`: auth and session paths (`cookies`, `local storage`, `session storage`, `indexeddb`, `login data`, `web data`, `network`, `keychain`, `keyring`, `tokens`, `credentials`, `local state`, `*.ldb`, plus recipe `sensitive_paths`) fail with `21` unless `--unsafe-allow-auth`; traversal (`..`, absolute, drive-prefixed, symlink or Windows reparse escape out of the source root) is `21` and never bypassed; conservative text/JSON credential detection (`api_key`, `apiKey`, `token`, `secret`, `password`, `authorization`, `ANTHROPIC_API_KEY`, `OPENAI_API_KEY`, `GITHUB_TOKEN`, `ghp_`, `sk-`, `mcpServers` blocks with `env`/`command`) refuses secrets with `21` and has no bypass flag; `--replace` avoids silent clobbering; Windows falls back to hardlinks when symlinks are not permitted and records `link_mode` in `profiles.json` |
| Diff inspector (SEP-031) | `separately diff <app> <profile> [--json]` verifies recorded link identity, compares ordinary files up to 8 MiB by SHA-256 and size, reports directories, unreadable paths or larger files as `not_compared` with a reason, and re-runs the conservative credential detector on linked and shared files (exit `21`, redacted relative path + rule category only). File contents are never printed |
| OAuth guardrails (SEP-032) | `oauth_scheme` per recipe; `plan --json` carries `oauth_guidance`; the first `run` of a browser-URI recipe warns with the scheme and any other running profile, and `ack-oauth` / `--ack-oauth` / `--no-oauth-warn` control the warning |
| Recipe-to-docs generator (SEP-042) | `separately docs-gen --out <dir>` reads every validated `recipes/*.yaml` sorted by slug and renders `docs/generated/compatibility.md`, the `site/separately/` landing page, the apps index, one static zero-tracker page per recipe (search-intent title, canonical link, `SoftwareApplication` JSON-LD, copyable `add`/`run`/`link`/`diff`/`remove --purge` commands from the recipe's real `shareable_paths`, OS isolation table, `window_stamp`/OAuth/`_MASReceipt` notes) and `sitemap.xml`; LF-normalized and byte-identical across Ubuntu, macOS and Windows; `separately docs-gen --check --out .` runs in CI on all three legs and exits `12` on drift |
| Tray UI (SEP-041) | `separately tray` is a dependency-free native tray: Win32 notification icon and popup menu, macOS `NSStatusItem` helper compiled by `build.rs`, and Linux StatusNotifierItem + dbusmenu over the session bus. The shared menu model lists running/stopped profiles with disk usage and exposes Launch / Purge / Create plus Quit; every action calls the same `launch_profile`, `add_profile` and `remove_profile` core functions as the CLI. `build.rs` only compiles the Objective-C helper on macOS (no new crates); `tray_menu`/action tests are headless and Linux fails closed without a session bus. Measured tray figure: the v0.3.0 release `separately.exe` build (`x86_64-pc-windows-msvc`, rehearsal run 51696334119) on GitHub-hosted `windows-latest` (Windows Server 2025 Datacenter Build 26100 AMD64), 5 seconds after launch: Windows idle tray Working Set **9.37 MB** (< 30 MB gate), Private 1.52 MB, recorded in [docs/verification/2026-12-windows-ci.md](docs/verification/2026-12-windows-ci.md) |
| App prober and leak verifier (SEP-050–SEP-055) | **Complete:** `separately probe` fingerprints read-only (`--json`), verifies candidates in a sterile decoy home (`--verify`, exit `22`/`23`/`24`, reports observable decoy-home leaks and is not a security certification), runs the bounded Tier 1 → Tier 2 → Tier 3 ladder (`--try-strategies`), emits validated schema-v1 draft YAML (`--write`, always `tier: untested`, `shareable_paths: []`) that loads from local recipes (`SEPARATELY_RECIPES_DIR`, fail-closed exit `12`), adds OS-specific job/HWND/registry/bwrap-sentinel/cfprefsd checks, writes secret-free schema-1 reports (`--report`) with NDJSON progress (`--progress-json`) and `doctor --probe-env`, and runs a real VS Code probe E2E across Linux, Windows and macOS. See [docs/probing-new-apps.md](docs/probing-new-apps.md) and [docs/roadmap-v0.4.md](docs/roadmap-v0.4.md) |
| Release pipeline, packaging and SBOM (SEP-043) | `fixtures/canary-app` is a `publish = false` workspace fixture (release builds, `cargo install` and archives ship only `separately`); `packaging/` holds versioned WinGet (zip + portable nested installer), Scoop, Homebrew **Formula** and AUR templates plus `render.sh` (LF, no unexpanded `{{...}}`; AppImage deferred for `v0.3.0`); `.github/workflows/release.yml` builds 4 targets (Windows x64 zip, Linux x64 tar.gz + `.deb`, macOS arm64/x64 tar.gz) on a single macOS runner (arm64 and x64 cross-compiled in one job), asserts each stripped binary is under the 10 MB gate (per-target build/target triple sizes are reported by the release matrix), writes LF `SHA256SUMS.txt`, generates a CycloneDX 1.6 `sbom.cdx.json`, fails license evidence when a locked runtime dependency lacks SPDX metadata, guards `assemble` + native validation jobs with `!cancelled()`, computes `targets_complete`, fails closed on tag releases when a target is missing while surfacing `targets_complete` in rehearsal summaries, validates rendered Homebrew Formula/Scoop/WinGet manifests plus a portable-archive smoke test, and publishes a GitHub Release only after all targets assemble and the Homebrew, Scoop, and WinGet validation jobs succeed; `v0.3.0` ships as a disclosed unsigned release (SignPath enrollment follows the first public release) per `docs/code-signing-policy.md`; `docs/release-checklist.md` documents the physical matrix and OS-scoped verification (hosted Windows checks in `docs/verification/2026-12-windows-ci.md`; `physical_verified` remains pending real hardware) |
