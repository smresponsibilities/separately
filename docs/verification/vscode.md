# VS Code — real-app CI evidence

VS Code carries `ci_real_app` for the OS lanes listed in `recipes/vscode.yaml`
(`verified_os: [windows, linux]`), from the hosted real-app E2E. These runs do
not verify physical hardware, and the macOS lane has not run yet.

- Commit: `6e5607f`
- App: official portable VS Code **1.151.1** (`SEPARATELY_E2E_VSCODE_VERSION=1.151.1`),
  downloaded per lane from `update.code.visualstudio.com`
- CI matrix run: <https://github.com/smresponsibilities/separately/actions/runs/51542769357>
- Real-app E2E run: <https://github.com/smresponsibilities/separately/actions/runs/51542769325>
- Test date: 2026-12-23

## VS Code — Windows

- Verification tier: ci_real_app
- OS build: `windows-latest` GitHub-hosted runner
- App version: 1.151.1 (`win32-x64-archive` portable zip, `Code.exe`)
- Test date: 2026-12-23
- Taskbar identity: pass — two distinct live `AppUserModelId` windows
  (`Separately.vscode.alpha`, `Separately.vscode.beta`) on launch and on reopen,
  stamped by the in-process window watcher
- Live profile guard: pass — a duplicate `run` and a `--purge` while running both
  exit `30` without changing ownership or disturbing the other profile
- Persistent session after relaunch: pass — per-profile `state.vscdb`, seeded
  settings and the session marker survive stop and reopen
- Clean purge (profile, launcher, AppUserModelId registration; shared source
  untouched): pass
- Caveat: VS Code writes its startup flags to `%USERPROFILE%\.vscode\argv.json`
  outside the profile whatever `--user-data-dir` says
  (<https://github.com/microsoft/vscode/issues/84808>). The E2E tolerates exactly
  that file and fails on any other host config; the recipe does not override
  `USERPROFILE` or `HOME`.
- Evidence: job
  [159328102668](https://github.com/smresponsibilities/separately/actions/runs/51542769325/job/159328102668),
  artifact `vscode-desktop-receipt-Windows`

## VS Code — Linux

- Verification tier: ci_real_app
- OS build: `ubuntu-latest` GitHub-hosted runner, Xvfb `1280x800x24` under
  `xvfb-run`, `dbus-run-session`
- App version: 1.151.1 (`linux-x64` portable tar.gz, `code`)
- Test date: 2026-12-23
- Session and filesystem isolation: pass — bubblewrap sandbox with the filtered
  D-Bus proxy; the host `$HOME/.ssh` sentinel returns `ENOENT` while profile data
  stays readable
- Window evidence: pass — two visible X11 windows owned by the current launcher,
  titled `separately-e2e-alpha` and `separately-e2e-beta`, on launch and reopen;
  the run logs `profile_windows=2` for both phases
- Dock grouping: `unsupported-shared-class` — both windows report `WM_CLASS=code`.
  Stock VS Code sets its package desktop name at startup and ignores `--class`
  (<https://github.com/electron/electron/issues/45866>), so a per-profile dock
  identity is **not** claimed; `StartupWMClass` in the generated `.desktop` is a
  best-effort hint only
- Linked `settings.json` (`link`, `diff`, `unlink --copy`): pass
- Clean purge: pass, with zero leftover `xdg-dbus-proxy` processes
- Evidence: job
  [159328103300](https://github.com/smresponsibilities/separately/actions/runs/51542769325/job/159328103300),
  artifact `vscode-desktop-receipt-Linux`

## VS Code — macOS (not run, not claimed)

The macOS lane has never completed on this branch:

- `25b310d`: failed in `Set portable executable path` — the bundle resolver
  self-check compared a `/private/var/...` path with `/var/...`
  (job 158896790222). Fixed in `6e5607f`.
- `6e5607f`: three attempts (jobs `159295462620`, `159316159732`, `159328099652`)
  were each cancelled after 15m0s with
  `The job was not acquired by Runner of type hosted even after multiple attempts`
  — GitHub's macOS arm64 capacity notice, not a test result.

macOS therefore stays out of `verified_os`. Adding it is a one-line recipe change
plus a `docs-gen` run once that lane has actually passed; the harness itself needs
no further change.

## Not verified by CI

Taskbar and dock pinning on physical hardware, real account sign-in, and survival
across an upstream VS Code update. Those stay on the `physical_verified`
checklist in `docs/release-checklist.md`.

