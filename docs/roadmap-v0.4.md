# Milestone 5 — Intelligent App Prober & Empirical Leak Verifier (`v0.4.0`)

**Status:** SEP-050 through SEP-055 are implemented and complete.

Separately must never guess an isolation strategy at live-launch time: an app
that ignores `--user-data-dir` or `%APPDATA%` usually does not crash — it
silently opens or overwrites the user's real account. Milestone 5 therefore
inspects targets read-only first, then verifies candidate strategies against a
sterile decoy home before a recipe is ever used for a real login.

## Static fingerprint matrix (read-only, zero execution)

| Target signal (on disk) | Detection method (zero extra heavy deps) | Candidate strategy | Auto-flagged risks |
| --- | --- | --- | --- |
| macOS App Store bundle | `Contents/_MASReceipt/receipt` exists | Reject immediately (`20 APP_UNSUPPORTED`) | App Sandbox ignores external data-dir redirects |
| macOS sandboxed `.app` | Mach-O `LC_CODE_SIGNATURE` entitlements (or `codesign -d --entitlements :-`) include `com.apple.security.app-sandbox` | Warn and require `--verify` | `cfprefsd` / container isolation bypass |
| Windows MSIX / Store | Path under `WindowsApps\` or sibling `AppxManifest.xml` | `APPDATA` + `window_stamp: true` + flag `msix_container` | WinRT ApplicationData virtualization and Job Object breakout |
| Linux Flatpak / Snap | Path under `/var/lib/flatpak`, `~/.local/share/flatpak`, `/snap/`, or wrapper invoking `flatpak`/`snap` | Reject immediately (`20 APP_UNSUPPORTED`) | Nested `bwrap` conflict; advise native tarball/deb |
| Linux AppImage | ELF bytes 8..11 equal `AI\x02` | Flag `appimage_fuse` | FUSE mount fails inside `bwrap`; advise `--appimage-extract` |
| VS Code / Code-OSS fork | `resources/app/product.json` (or ASAR header JSON) | `--user-data-dir={profile_dir}`, `--extensions-dir={profile_dir}/extensions`, `VSCODE_CLI_DATA_DIR={profile_dir}/cli` | Extract `oauth_scheme` from `urlProtocol`; warn about `argv.json` and Linux dock grouping |
| Generic Electron | `resources/app.asar` or `Electron Framework.framework` plus `chrome_100_percent.pak` | `--user-data-dir={profile_dir}` plus OS env/bwrap | Check Windows Squirrel `Update.exe` versioned folders |
| Chromium / CEF | `chrome_100_percent.pak`, `libcef.so`, `chrome.dll` (no `app.asar`) | `--user-data-dir={profile_dir}` | Standard single-instance lock only |
| WebView2 / Tauri (Windows) | Sibling `WebView2Loader.dll` or PE import table entry | `WEBVIEW2_USER_DATA_FOLDER={profile_dir}` plus `APPDATA`/`LOCALAPPDATA` | `HKCU\Software` registry state |
| Gecko / Firefox / Thunderbird | `omni.ja` plus `xul.dll`/`libxul.so` | `--profile {profile_dir} --no-remote` | Profile manager lockfile |
| Qt / GTK / unknown native | ELF `DT_NEEDED` (`libQt*`, `libgtk*`, `libwebkit*`) or PE/Mach-O fallback | Linux: `bwrap` fake `$HOME` + `XDG_*`; Windows: `APPDATA`/`LOCALAPPDATA`; macOS: fail closed unless `--verify` passes | Windows Registry (`HKCU`), macOS `cfprefsd`, OS Keychain/libsecret |

## Bounded strategy escalation ladder

Never guess `shareable_paths` (always emit `[]`) and never auto-promote a probed
recipe past `tier: untested` — login persistence and update survival still need
a human. Only inside `probe --verify --try-strategies`, test candidates
sequentially in a throwaway decoy home and stop at the first strategy that
passes all four empirical gates:

1. **Tier 1 — framework-native flags + framework env overrides** (for example
   `--user-data-dir` + `VSCODE_CLI_DATA_DIR`, or
   `WEBVIEW2_USER_DATA_FOLDER`).
2. **Tier 2 — framework flags + OS environment/sandbox isolation**
   (`APPDATA`/`LOCALAPPDATA` on Windows; `bwrap` fake `$HOME` + `XDG_*` on
   Linux; `HOME` + `XDG_*` on macOS).
3. **Tier 3 — pure OS isolation** (`bwrap` fake `$HOME` on Linux;
   `APPDATA`/`LOCALAPPDATA` + `window_stamp: true` on Windows).

New typed probe exit codes are defined in
[`docs/failure-model.md`](failure-model.md): `22 PROBE_LEAK_DETECTED`,
`23 PROBE_SINGLE_INSTANCE_COLLAPSE`, and `24 PROBE_INCONCLUSIVE`.

## SEP-050 — Static binary & bundle fingerprinter

**Command:** `separately probe <path> [--json]`

**Goal:** Inspect any executable or `.app` bundle read-only on disk, identify
its framework/container/OAuth schemes, and emit a structured fingerprint report
plus ordered candidate strategies with zero execution.

**Deliverables:** `src/probe/mod.rs`, `src/probe/fingerprint.rs`, CLI subcommand
`separately probe <path> [--json]`.

**Substeps:**

1. Implement OS-aware target normalization: resolve symlinks, unwrap a macOS
   `.app` to `Contents/MacOS/<CFBundleExecutable>` plus `Info.plist`, unwrap a
   Windows `.lnk` when passed, and detect Windows Squirrel `Update.exe`
   layouts.
2. Implement container/blocklist checks first:
   - macOS `Contents/_MASReceipt/receipt` → exit `20 APP_UNSUPPORTED`.
   - Linux Flatpak/Snap paths or wrapper scripts → exit `20 APP_UNSUPPORTED`.
   - Linux Type-2 AppImage (`AI\x02` at offset 8) → `appimage_fuse` warning.
   - Windows `WindowsApps` / `AppxManifest.xml` → `msix_container` warning.
3. Implement zero-dependency binary/resource fingerprint detectors:
   - Electron (`app.asar` / `Electron Framework.framework`) plus a lightweight
     ASAR header / `product.json` reader to identify VS Code forks
     (`urlProtocol`, `dataFolderName`).
   - Chromium/CEF (`chrome_100_percent.pak`, `libcef`).
   - WebView2 (`WebView2Loader.dll`), Gecko (`omni.ja`), Qt/GTK (ELF
     `DT_NEEDED` / DLL names).
4. Extract candidate OAuth URI schemes from macOS `Info.plist`
   (`CFBundleURLSchemes`), Linux `.desktop` (`x-scheme-handler/*`), or
   `product.json` (`urlProtocol`).
5. Emit deterministic text and `--json` output listing `resolved_binary`,
   `framework`, `confidence` (`high|medium|low`), `container_flags`,
   `detected_oauth_schemes`, and ordered `candidate_strategies`. JSON carries
   `schema: 1` and exact `matched_markers: [...]` evidence paths.

**How to test:** Unit tests in `tests/probe_fingerprint.rs` using synthetic
directory fixtures (zero real apps required): synthetic Electron bundle, VS
Code fork with `product.json`, `_MASReceipt` `.app`, Flatpak wrapper script,
AppImage magic header, WebView2 directory, Gecko directory, and unknown
ELF/EXE. In `e2e.yml`, run
`separately probe <SEPARATELY_E2E_VSCODE_BIN> --json` and assert
`framework == "vscode_fork"`, `detected_oauth_schemes` contains `vscode`, and
candidate #1 includes `--user-data-dir` and `VSCODE_CLI_DATA_DIR`.

**How to see progress:** The CLI prints a clean phase summary:

```text
[1/1] fingerprint: resolved=... framework=vscode_fork confidence=high schemes=[vscode://] candidates=3
```

`--json` prints one versioned `schema: 1` ProbeFingerprint object with
`matched_markers`.

**How to see failure:** Blocked containers (`_MASReceipt`, Flatpak/Snap) exit
immediately with `20 APP_UNSUPPORTED` and print the exact marker path that
triggered the block. Non-existent or non-executable targets exit `10`
(`BINARY_NOT_FOUND`) / `12` (`INVALID_INPUT`). Low-confidence unknown binaries
explicitly emit `confidence: "low"` and `requires_verify: true` — never fake
high confidence.

## SEP-051 — Sterile decoy harness & empirical leak verifier (`--verify`)

**Goal:** Execute a candidate isolation strategy against a disposable
`decoy_home` to prove two concurrent instances bootstrap isolated state without
writing outside `{profile_dir}` or collapsing into one process.

**Deliverables:** `src/probe/verify.rs`; new `fixtures/canary-app`
failure-simulation flags `--leak-home <file>`, `--collapse-second`, and
`--no-write`.

**Substeps:**

1. Extend `fixtures/canary-app` with three deterministic modes:
   `--leak-home <relpath>` writes a file into `$HOME`/`%USERPROFILE%` outside
   `{profile_dir}`; `--collapse-second` uses a shared lockfile in `$HOME` so
   the second concurrent instance exits `0` immediately; `--no-write` boots and
   sleeps without writing anything to `{profile_dir}`.
2. Build the sterile `decoy_home` workspace in a temp directory: seed sentinel
   files (`decoy_home/.ssh/probe_sentinel`, `decoy_home/.probe_canary`),
   override outer `HOME`, `USERPROFILE`, `APPDATA`, `LOCALAPPDATA`,
   `XDG_CONFIG_HOME`, `XDG_DATA_HOME`, `XDG_CACHE_HOME` for the probe run, and
   snapshot a recursive file inventory (`relpath`, size, mtime) before launch.
3. Implement the four empirical phases bounded by `--timeout <secs>` (default
   15):
   - Phase 1 (Bootstrap): launch probe-a, poll until profile A has at least one
     created file or timeout.
   - Phase 2 (Dual concurrency): while probe-a is alive, launch probe-b; assert
     both remain alive with distinct PIDs for a 4-second stabilization window
     and both write to their respective profile dirs.
   - Phase 3 (Clean teardown): terminate both via Job Object / bwrap /
     process-group kill; assert zero orphan child processes or
     `xdg-dbus-proxy` leftovers.
   - Phase 4 (Leak diff): diff `decoy_home` pre vs. post; every created or
     modified path outside `profile_a` / `profile_b` (unless matched by an
     explicit recipe caveat allowlist) is recorded as a leak.
4. Guarantee `Drop` cleanup of `decoy_home` and child processes even on panic
   or Ctrl+C (optional `--keep-workdir` for debugging).

**How to test:** `tests/probe_verify.rs` against `canary-app` on all three
OSes: normal canary → exit `0`, `leaked_paths: []`, `dual_instance: "passed"`;
`--leak-home .secret/token` → exit `22 PROBE_LEAK_DETECTED` listing
`.secret/token`; `--collapse-second` → exit `23
PROBE_SINGLE_INSTANCE_COLLAPSE`; `--no-write` → exit `24 PROBE_INCONCLUSIVE`.
Verify real host `$HOME`/`%APPDATA%` mtimes are untouched across all four
tests.

**How to see progress:** Live step-by-step stderr progress (or NDJSON events
with `--progress-json`):

```text
[probe] phase 1/4: bootstrap probe-a (pid=..., 42 files written in 1.8s)
[probe] phase 2/4: dual-instance check (probe-a pid=..., probe-b pid=..., alive 4.0s)
[probe] phase 3/4: teardown (0 orphan processes)
[probe] phase 4/4: decoy_home diff (0 leaked paths)
```

**How to see failure:** Prints the exact failing phase with structured
diagnosis and exits `22`, `23`, or `24`. Exit `22` prints
`LEAKED PATHS (outside profile_dir):` with every relative path and byte size.
Exit `23` prints `probe-b exited early (code=0 after 240ms) while probe-a
remained alive — single-instance lock collapsed`. Exit `24` prints the exact
reason (no files written to `profile_dir` within 15s, or probe-a crashed with
its exit code and the last 20 lines of captured stderr).

## SEP-052 — Bounded strategy ladder, draft recipe emitter & local user recipes

**Goal:** Allow `separately probe <path> --verify --try-strategies --write` to
test candidates in order, pick the first leak-free strategy, save a valid local
recipe, and let `add`/`run`/`plan` load user-local recipes alongside bundled
ones.

**Deliverables:** `src/probe/ladder.rs`, `src/probe/emit.rs`, and a local
recipe loader in `src/recipes.rs` (`<config_dir>/separately/recipes/*.yaml`).

**Substeps:**

1. Wire the bounded escalation ladder (Tier 1 → Tier 2 → Tier 3) so
   `--try-strategies` runs SEP-051 per candidate and stops immediately on the
   first full pass, recording why earlier candidates failed.
2. Emit deterministic YAML conforming strictly to
   `schemas/recipe-v1.schema.json`: always `verification.tier: untested`
   (never auto-promote to `ci_real_app` or `physical_verified`), always
   `shareable_paths: []`, populate `oauth_scheme` when statically detected and
   auto-generated caveats for detected OS warnings. Validate through the
   existing recipe-v1 parser/validator before writing atomically.
3. Support user-local recipe lookup
   (`<config_dir>/separately/recipes/<id>.yaml`): bundled recipes stay
   immutable; local recipes extend available apps or override only with
   explicit notice in `list`/`doctor` (`source: bundled | local`). Reject
   invalid local recipes fail-closed with exit `12` (`INVALID_INPUT`).
4. Add `--write [path]` and `--id <slug>` flags to `separately probe`
   (dry-run stdout unless `--write` is passed).

**How to test:** `tests/probe_ladder.rs`: configure a canary mode that ignores
`--user-data-dir` (fails Tier 1 with exit `22`) but obeys fake
`$HOME`/`APPDATA` (passes Tier 2); assert `--try-strategies` fails Tier 1,
succeeds on Tier 2, emits valid YAML, writes to the local recipe dir, and
`separately add <slug> test1` + `separately run <slug> test1` succeeds
immediately. Assert emitted YAML always has `verification.tier == "untested"`
and `shareable_paths == []`; assert corrupt local recipes exit `12` cleanly.

**How to see progress:** Ladder prints per-candidate verdicts in real time:

```text
candidate 1/3 (electron_flags): FAIL (exit 22: leaked .foo/cache)
candidate 2/3 (electron_flags+env_isolation): PASS (0 leaks, dual PIDs verified, 6.2s)
wrote draft recipe -> ~/.config/separately/recipes/<slug>.yaml (schema v1 valid, tier: untested)
```

**How to see failure:** If all candidates fail, exit with the most specific
failure code (`22` > `23` > `24`), write no recipe file (fail-closed), and
print a compact comparison table of every candidate's failure reason.

## SEP-053 — OS-specific deep leak detectors (Windows / Linux / macOS)

**Goal:** Catch non-filesystem leaks that `decoy_home` diffing alone misses on
each desktop OS.

**Deliverables:** `src/probe/os_windows.rs`, `src/probe/os_linux.rs`,
`src/probe/os_macos.rs`.

**Substeps:**

1. Windows: verify Job Object PID containment during probe-a (flag
   `job_object_escape` if a matching child appears outside the Job Object);
   poll `EnumWindows` for a real top-level HWND and test
   `SHGetPropertyStoreForWindow` AUMID stampability (setting `window_stamp:
   true` in the emitted recipe when it succeeds); snapshot top-level subkey
   names under `HKCU\Software` before/after probe-a (read-only) and flag newly
   created vendor keys as a `registry_state_warning` caveat.
2. Linux: probe `decoy_home/.ssh/probe_sentinel` inside `bwrap` (assert
   `ENOENT`); capture `xdg-dbus-proxy` blocked-call logs when available to flag
   `org.freedesktop.secrets` / `org.kde.kwalletd*` access as a
   `shared_keyring_warning` caveat; detect a headless environment without
   `$DISPLAY`/`$WAYLAND_DISPLAY` and fail cleanly with exit `11` plus an
   `xvfb-run` hint instead of misclassifying a display crash as
   `PROBE_INCONCLUSIVE`.
3. macOS: read `CFBundleIdentifier` from `Info.plist` and check
   existence/mtime of `~/Library/Preferences/<bundle_id>.plist` (read-only
   before/after) to catch `cfprefsd` bypass leaks that ignore `$HOME`; parse
   entitlements for `com.apple.security.app-sandbox` and emit an
   `app_sandbox_warning` caveat.

**How to test:** Windows: exercise a Win32 window fixture or real VS Code in
`e2e.yml` and assert HWND + AUMID detection sets `window_stamp` metadata.
Linux: under `xvfb-run -a dbus-run-session` confirm sentinel `ENOENT`, zero
orphan proxies, and clean exit `11` when both `DISPLAY` and `WAYLAND_DISPLAY`
are unset for GUI apps. macOS: unit-test `Info.plist` identifier/schemes and
entitlement parsing against synthetic plist fixtures.

**How to see progress:** Each OS check appears under `os_checks` in probe
output (`windows_job_containment: pass`, `windows_hwnd_aumid: pass`,
`linux_bwrap_sentinel: pass`, `macos_cfprefsd_check: pass`).

**How to see failure:** Hard isolation breaches (sandbox sentinel readable,
`cfprefsd` wrote outside the decoy) trigger `22 PROBE_LEAK_DETECTED`. Soft
shared-store risks (`HKCU\Software\<NewKey>`, `org.freedesktop.secrets`,
macOS Keychain) emit explicit `warnings[]` written into the recipe's
`caveats`, visible before the user ever logs in.

## SEP-054 — Progress telemetry, structured reports & diagnostics

**Goal:** Give users, contributors, and CI runners clear visibility into every
probe step and machine-readable artifacts for debugging or opening recipe PRs.

**Deliverables:** `src/probe/report.rs`; updates to `docs/failure-model.md`
and `docs/testing.md`.

**Substeps:**

1. Add `--report <path.json>` to `separately probe` to save a complete,
   secret-free JSON report (`ProbeReport` v1): OS version, binary SHA-256
   (first 12 chars plus path), framework fingerprint, every candidate
   attempted with duration, exit verdict, leaked relative paths (never file
   contents), OS warnings, and emitted recipe YAML.
2. Add `--progress-json` (line-delimited JSON events on stderr) so GUI/tray
   wrappers or CI scripts can stream `phase_start`, `phase_progress`,
   `candidate_result`, and `probe_complete`.
3. Enforce the zero-secret invariant: never serialize file contents, env var
   values containing `TOKEN`/`KEY`/`SECRET`/`PASS`, or raw host usernames
   (redact the user-home prefix to `<HOME>`).
4. Add `separately doctor --probe-env` to confirm `bwrap`/`xvfb-run` (Linux),
   `codesign` (macOS), or Win32 Job Object readiness before probing.

**How to test:** Unit test that a canary secret string inside a leaked file
never appears in stdout, stderr, or `--report` JSON. Unit test that
`--progress-json` emits valid newline-delimited JSON objects with monotonic
timestamps and matching final status.

**How to see progress:** Human mode prints live `[phase X/4]` lines with
elapsed seconds and candidate status; `--progress-json` streams one JSON line
per phase; `--report report.json` writes the full summary on both pass and
fail.

**How to see failure:** Even when `separately probe` exits `22`/`23`/`24`,
`--report <path.json>` is still written with `status: "failed"`, `exit_code`,
`failing_phase`, `leaked_paths`, and `remediation_hint`, so CI uploads it as a
downloadable artifact on failure.

## SEP-055 — Docs, docs-gen, community recipe PR flow & real-app CI proof

**Goal:** Wire `separately probe` into documentation, real-app E2E CI, and a
frictionless community recipe contribution workflow.

**Deliverables:** `docs/probing-new-apps.md`, probe leg in
`.github/workflows/e2e.yml`, `ROADMAP.md` update, and
`docs/verification/README.md` update.

**Substeps:**

1. Write `docs/probing-new-apps.md` documenting step-by-step usage
   (`separately probe <path> --verify --try-strategies --write --report
   probe-report.json`), the exact meaning of exit codes `20`, `22`, `23`, and
   `24`, how to turn a `22` leak report (like `~/.vscode/cli`) into an env
   override or caveat, and how to submit a community recipe PR (run probe,
   manually verify real two-account login/restart/update survival, attach
   `docs/verification/<date>-<app>-<os>.md`, open PR).
2. Add a real-app probe E2E test in `tests/e2e_real_app.rs` across Ubuntu,
   Windows, and macOS: run
   `separately probe <VSCODE_BIN> --verify --try-strategies --report
   probe-vscode.json` against the downloaded official VS Code 1.151.1 binary;
   assert exit `0`, zero leaked paths (fingerprinter deduces
   `VSCODE_CLI_DATA_DIR` from `product.json`), `dual_instance: "passed"`, and
   valid emitted recipe YAML. Upload `probe-vscode.json` with `if: always()`
   so failures are inspectable without log digging.
3. Update `README.md`, `ROADMAP.md`, and `separately docs-gen` (the site
   mentions `separately probe` for unlisted apps; `docs-gen --check` passes).
4. Verify stripped binary size across all four release targets stays under
   the 10 MB gate (release profile `lto = "thin"`, `strip = true`,
   `codegen-units = 1`; design target under 1.5 MB per target triple; measured
   sizes are reported per target in the release matrix with build/conditions).

**How to test:** `ci.yml` (4/4), `e2e.yml` (3/3 including the real VS Code
probe `--verify`), and `separately docs-gen --check`; `release.yml` rehearsal
confirming binary size under 10 MB and `targets_complete: true`.

**How to see progress:** `e2e.yml` uploads `probe-vscode.json` per OS; the
summary shows `framework: vscode_fork`, `candidate: 1/3 PASS`, `leaks: 0`;
`ROADMAP.md` tracks SEP-050–SEP-055 under Milestone 5.

**How to see failure:** If an upstream VS Code update introduces a new
directory leak outside `{profile_dir}`, the `e2e.yml` probe test fails with
exit `22` and `probe-vscode.json` names the exact leaked path.
