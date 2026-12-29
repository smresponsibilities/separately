# VS Code — real-app CI evidence

VS Code carries `ci_real_app` for all three hosted OS lanes
(`verified_os: [windows, linux, macos]`), from the hosted real-app E2E. These
runs do not verify physical hardware. The additional GitHub-hosted Windows
release-bundle checks are recorded in
[2026-12-windows-ci.md](2026-12-windows-ci.md); a physical Windows 11 pass is
still required before any `physical_verified` promotion.

- Commit: `98a9acd`
- App: official portable VS Code **1.151.1** (`SEPARATELY_E2E_VSCODE_VERSION=1.151.1`),
  downloaded per lane from `update.code.visualstudio.com`
- CI matrix run: <https://github.com/smresponsibilities/separately/actions/runs/51562858350>
- Real-app E2E run: <https://github.com/smresponsibilities/separately/actions/runs/51562858416>
  (attempt 2 re-ran the macOS job after attempt 1 lost its runner on hosted
  macOS capacity)
- Test date: 2026-12-24

## VS Code — Windows

- Verification tier: ci_real_app
- OS build: `windows-latest` GitHub-hosted runner
- App version: 1.151.1 (`win32-x64-archive` portable zip, `Code.exe`)
- Test date: 2026-12-24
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
  [159371334912](https://github.com/smresponsibilities/separately/actions/runs/51562858416/job/159371334912),
  artifact `vscode-desktop-receipt-Windows`

## VS Code — Linux

- Verification tier: ci_real_app
- OS build: `ubuntu-latest` GitHub-hosted runner, Xvfb `1280x800x24` under
  `xvfb-run`, `dbus-run-session`
- App version: 1.151.1 (`linux-x64` portable tar.gz, `code`)
- Test date: 2026-12-24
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
  [159371253213](https://github.com/smresponsibilities/separately/actions/runs/51562858416/job/159371253213),
  artifact `vscode-desktop-receipt-Linux`

## VS Code — macOS

- Verification tier: ci_real_app
- OS build: `macos-latest` GitHub-hosted arm64 runner
- App version: 1.151.1 (`darwin-arm64` portable archive, `Code`)
- Test date: 2026-12-24
- Generated launcher: pass — both profiles launch through their generated
  `VS Code (<profile>).app` wrapper; each `Info.plist` carries the per-profile
  `CFBundleIdentifier`
- Live profile guard: pass — a duplicate `run` and a `--purge` while running both
  exit `30` without changing ownership or disturbing the other profile
- Persistent session after relaunch: pass — per-profile `state.vscdb`, seeded
  settings and the session marker survive stop and reopen
- Linked `settings.json` (`link`, `diff`, `unlink --copy`): pass
- Clean purge (profiles, wrapper bundles; shared source untouched): pass
- Window evidence: not measured (receipt window fields are null; Dock grouping
  is not claimed)
- Caveat: the E2E fixture root uses `/tmp` with a short basename so VS Code's
  single-instance IPC socket (`<user-data-dir>/1.15-main.sock`) stays under
  macOS's 104-byte Unix socket path limit. On `3762b7d` the long `$TMPDIR`
  fixture root made the first launch fail with `EINVAL` (job
  [159348055152](https://github.com/smresponsibilities/separately/actions/runs/51558642874/job/159348055152));
  fixed in `98a9acd`. Earlier attempts on `6e5607f` were cancelled for hosted
  macOS runner capacity, not test results.
- Evidence: job
  [159371250835](https://github.com/smresponsibilities/separately/actions/runs/51562858416/job/159371250835),
  artifact `vscode-desktop-receipt-macOS`

### User-local bundle discovery

For a per-user install, the bundled recipe searches
`~/Applications/Visual Studio Code.app/Contents/MacOS/` for `Code` (newer)
or `Electron` (older). The recipe's display label is “VS Code”, not the
[bundle's actual filename](https://code.visualstudio.com/docs/setup/mac).
A declared system installation still takes precedence. Finding the executable
is not evidence of successful native launch or Dock grouping.

## Not verified by CI

Taskbar and dock pinning on physical hardware, real account sign-in, and survival
across an upstream VS Code update. Those stay on the `physical_verified`
checklist in `docs/release-checklist.md`.
