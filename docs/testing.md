# Testing Separately

Proprietary apps (Discord, Claude, Cursor) cannot be bundled or logged into inside GitHub Actions. Isolation is therefore proven in four deterministic layers, and the last one is the only human step.

## Layer 1 — Unit and schema tests (offline, every commit)

- **Recipe conformance.** Every bundled recipe validates against `schemas/recipe-v1.schema.json`; tests pin required keys, closed key sets, status/OAuth enums, and four-tier verification metadata to the Rust validator. The parser enforces unique `id`, slug ids, known OSes, no unescaped shell metacharacters in `args`, and consistent `verification` fields. Recipe tiers are `untested`, `ci_canary`, `ci_real_app`, and `physical_verified`; CI never promotes a recipe to `physical_verified`.
- **Golden command snapshots.** `plan_json` is pinned to one golden JSON line (keys sorted: `app`, `args`, `binary`, `data_dir`, `env`, `isolation_mode`, `oauth_mode`, `profile`), and the CLI must emit the same bytes for `plan` and `run --dry-run --json`. Argument order is part of the contract: `bubblewrap` binds in sequence, so a reordered bind is a behaviour change and must fail. On Linux, a sandbox preview leaves the store untouched and emits `bwrap` as `binary`, including when an explicit app path is passed after `--`.
- **Icon determinism.** Hash generated `.ico`/`.png` output from a fixed synthetic PNG fixture, so Windows, Linux, and macOS runners produce the same bytes.
- **Denylist tests.** `separately link` rejects path traversal (`../Cookies`), symlink escapes, and auth/cookie files on every OS path separator.
- **Docs generator.** `docs-gen` reads any `recipes/*.yaml` directory, renders the compatibility matrix and one page per app, updates them with `--out`, and exits `12` when `--check` finds drift.
- **Tray model and actions.** `tests/tray.rs` checks the shared tray menu (profiles, stable disk-usage formatting, running/stopped state, quick-create choices) and drives Create, Launch and Purge through the same core functions as the CLI, including the OAuth warning path. Quick Create skips retained and occupied names; redirected profile folders neither report another folder's disk usage nor offer launch or purge. Tests restore the original folder and verify its controls return. The Linux controller-crash test kills only its disposable controller after a native worker has started. While that worker still holds the read-only inherited lease, the tray reports running with Launch/Purge unavailable, first-login guidance names the other profile, and the CLI rejects both actions. Once the worker exits, the same profile reopens and can be purged even when the original controller remains an unreaped zombie. Only confirmed dead Linux process states clear that PID signal; suspended, blocked, and uninspectable processes remain protected. Tray/OAuth queries never take the lifecycle lease; unsupported activity queries do not authorize actions. The Linux tray module also unit-tests its D-Bus properties, dbusmenu layout, click dispatch and error replies in-process. `tests/cli.rs` checks a corrupt store fails before any UI opens; `tests/linux.rs` checks `separately tray` exits `11` without a session bus and performs a real `dbus-run-session` handshake (auth, `Hello`, name ownership, watcher registration) before failing closed when no StatusNotifierWatcher is present. The native menu hosts themselves are exercised only on a desktop session. Linux tray protocol tests also send an old D-Bus item ID after adding a second profile and verify that it cannot purge either profile. Disk-usage label updates leave current controls actionable; a changed action or enabled state retires prior IDs. The Linux tray advertises D-Bus menu v2 for individual clicks, so libdbusmenu clients such as XFCE do not send unsupported grouped clicks.

## Layer 2 — Canary app integration harness (in CI)

`fixtures/canary-app` is a small `publish = false` workspace fixture binary (tests locate it beside `separately` in the target profile directory and it behaves like a real desktop app on all three runners):

- Takes `--user-data-dir <dir>` (required) and optional `--token` / `--hold-ms` (env `CANARY_TOKEN` / `CANARY_HOLD_MS` as fallback), and holds a **single-instance lockfile** inside the data dir. A second launch with the same data dir prints `LOCK_COLLISION` and exits `1`.
- Writes `token.txt` (the sentinel: `one` vs `two`) into its isolated data dir and echoes `settings.json` on its `READY` line.

Scenarios asserted in CI (`tests/canary.rs`):

| # | Scenario | Assertion |
| --- | --- | --- |
| 1 | Two canary launches on one data dir | Second prints `LOCK_COLLISION` and exits `1`; lock is released by the first |
| 2 | `separately run` `p1` and `p2` concurrently against the canary | Both alive, two distinct PIDs, separate `token.txt` files (`one`, `two`) |
| 3 | `separately remove cursor p1 --purge` while `p1` runs | Refused with exit `30` (`PROFILE_LOCKED`) |
| 4 | `separately remove cursor p1 --purge` after `p1` exits | `p1` data dir gone, `p2` and its `token.txt` untouched |

## Layer 3 — OS artifact and real-app verification (headless CI)

- **`windows-latest`** — parse generated `.lnk` files through Shell COM (`IPropertyStore`) and assert `PKEY_AppUserModel_ID` and `RelaunchCommand` match the profile. Execute the saved arguments for equal names in separate temporary stores with opposite inherited settings, verify each resolved data path, and assert `HKCU\Software\Classes\AppUserModelId\` is cleaned on `--purge`.
- **`ubuntu-latest`** — run `desktop-file-validate` on generated `.desktop` files; launch the canary under real `bwrap` and assert a host-side sentinel returns `ENOENT` while profile data remains readable; launch a generated desktop entry through real `gio` from a `PATH` without Cargo and assert a moved binary fails closed instead of falling back to a same-named command. Use real GIO to launch the same profile name in two private stores with the opposite ambient store; verify scoped cleanup and retained data on both sides.
- **`macos-latest`** — `plutil -lint` every generated wrapper `Info.plist` and assert unique `CFBundleIdentifier` values.
- **Real VS Code E2E (`.github/workflows/e2e.yml`)** — the official portable editor launches twice through `separately`: each instance reads and persists its own profile; share/link/diff, sandbox host-sentinel denial, and purge are checked. Windows requires two distinct live AppUserModelIDs on launch and reopen. The Linux X11 lane requires two distinct visible windows whose synthetic titles match the intended profile and whose owner PIDs descend from the current launcher. A persisted state DB or a similarly titled outside window cannot pass. The macOS lane validates its generated launcher and app profile state separately. Before the first launch it refuses `VSCODE_APPDATA`/`VSCODE_PORTABLE` overrides without creating shared data, and reopen evidence requires a renderer log in a session absent from the pre-launch snapshot without moving or deleting old logs.
- **Linux VS Code taskbar grouping is a separate capability, not certified by the isolation lane.** The stock portable editor sets its package desktop name (`code.desktop`) at startup, overriding `CHROME_DESKTOP` and leaving both windows with `WM_CLASS=code` despite different profiles. The Linux job reports `unsupported-shared-class` in that case, and reports `unverified-no-class` if either class is missing. Set `SEPARATELY_E2E_REQUIRE_DISTINCT_X11_CLASSES=1` when using the same harness to test a grouping-required configuration: either outcome fails that stricter check. No claim about installed packages, Wayland, or physical taskbars follows from this lane.
- Advance only the features measured: `ci_real_app` requires the isolation job green on every OS listed in that recipe's `verified_os` (see [ROADMAP.md](../ROADMAP.md)), not a passed taskbar-grouping gate. An OS whose lane has not run stays out of `verified_os`. Record exact app versions with the evidence, and leave physical verification separate.

## Layer 4 — Physical machine acceptance matrix (pre-release tag gate)

CI real-app E2E proves automated launch and isolation mechanics, not physical desktop UX. Ten minutes, real Windows 11 and a Wayland Linux machine, against VS Code, Discord, and Claude Desktop:

1. Pin Profile 1 and Profile 2 to the taskbar/dock, close both, reopen from the pinned icons — they must stay separate and open the right accounts.
2. Start an OAuth login in Profile 2 while Profile 1 runs — the warning or flow must match the documented caveat.
3. Update the upstream app — Profile 2 must still launch without rebuilding.

No release tag without this checklist passing and its result recorded in the release notes.

For Gecko on Windows, the profile candidates set `MOZ_NO_REMOTE=1` and
`MOZ_CRASHREPORTER_DISABLE=1`, and use Firefox's
`--profile {profile_dir} --no-remote` plus `--wait-for-browser`: launcher
handoff must not look like browser exit, a second instance must not collapse
into the first, and the Windows crash helper must not write a log under the
real user profile. The Windows gauntlet fixture also removes Firefox's
installer-created Default Browser Agent scheduled task before the baseline
snapshot so a daily OS task is not attributed to the probe.
The Linux and Windows canaries still reject an early zero exit and require
both profiles to write state independently with no leaks. The flag is not
a sandbox override and is never passed to Gecko on Linux or macOS. A pass
for these fixtures does not replace the official browser gauntlet.

Before either probe app starts, an environment strategy that sets
`TMPDIR`, `TMP`, or `TEMP` to a child of `{profile_dir}` prepares that
profile-owned directory using the production launch policy. The empty
directory is not evidence of app writes. The decoy and host-write checks
remain unchanged.

Before returning a verified recipe, the probe confirms its own temporary
workspace is gone (or explicitly retained with `--keep-workdir`). On
Windows, sharing and deletion errors get one bounded cleanup period. If
cleanup cannot be confirmed, the strategy ladder stops before trying
another candidate or writing a recipe; a pre-existing isolation failure
is preserved and cleanup has its own `probe_workspace_cleanup` receipt.
This is not an exclusion from the gauntlet's host-filesystem audit.

On Linux, the strategy probe mounts a fresh, minimal device tree in bubblewrap
rather than bind-mounting the host's `/dev`. A runtime regression opens
`/dev/null` for both reading and writing and verifies the host-home sentinel
stays hidden while the profile is writable. If bubblewrap or the home
overlay is unavailable, the CLI reports an inconclusive probe without
starting the target outside containment. The official VS Code gate is separate: it still has to start both editors with their own application
sandbox enabled. A failed launch is not counted as a verified recipe.

## Milestone 5 probe verification matrix (v0.4.0)

| Ticket | Command to run | Green progress signal | Exact failure signal |
| --- | --- | --- | --- |
| SEP-044 | `cargo test --workspace && separately docs-gen --check` | Clean `docs/verification/` tier alignment; zero host launcher files touched; native `\` paths on Windows | Exit `12` on `docs-gen --check`; mixed `/` in Windows `plan --json` |
| SEP-050 | `cargo test --test probe_fingerprint` | Deterministic `ProbeFingerprint` JSON for all 8 fixture types | Wrong framework, missing OAuth scheme, or `_MASReceipt`/Flatpak not returning exit `20` |
| SEP-051 | `cargo test --test probe_verify` | Canary app passes all 4 phases (0 leaks, 0 orphans); simulated leaks/collapses/no-writes return exact codes | Exit `22` (leaked path listed), `23` (collapse detected), `24` (inconclusive/timeout), or host `$HOME` modified |
| SEP-052 | `cargo test --test probe_ladder` | Ladder skips failing Tier 1, passes Tier 2, writes valid `tier: untested` YAML usable by `add`/`run` | Broken YAML emitted, `shareable_paths` non-empty, or recipe written despite all candidates failing |
| SEP-053 | `cargo test --workspace` plus OS CI jobs | `os_checks` report Job/HWND (Windows), bwrap sentinel (Linux), cfprefsd/entitlements (macOS) | Sentinel readable (`22`), cfprefsd bypass (`22`), headless Linux misclassified instead of exit `11` |
| SEP-054 | `cargo test --test probe_report` | Secret-free `report.json` written on both pass and fail; valid NDJSON `--progress-json` | Canary secret string found in stdout, stderr, or `report.json`, or missing report on non-zero exit |
| SEP-055 | `e2e.yml` (Windows/Linux/macOS) | Real VS Code probed end-to-end with exit `0`, 0 leaks, `probe-vscode.json` artifact uploaded | Exit `22`/`23`/`24` on real VS Code; `docs-gen --check` drift (`12`); stripped release binary over the 10 MB gate for its target triple |
