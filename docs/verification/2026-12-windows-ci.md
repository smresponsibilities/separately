# Windows CI verification — 2026-12-25

This is hosted CI evidence, not a physical Windows 11 machine pass. The
release rehearsal bundle was exercised on GitHub's hosted `windows-latest`
runner, which reports **Microsoft Windows Server 2025 Datacenter, Build 26100,
AMD64**. Interactive-only observations (SmartScreen dialog, manual taskbar
pinning, menu clicks) were not available on the hosted runner and remain
required before promoting any recipe to `physical_verified`.

## Windows release and tray — 2026-12-25

- Date / OS build: 2026-12-25 | Microsoft Windows Server 2025 Datacenter Build 26100 (AMD64), GitHub-hosted `windows-latest` runner
- Release zip source and SHA-256: rehearsal run <https://github.com/smresponsibilities/separately/actions/runs/51696334119>, artifact `release-bundle`; `separately-v0.3.0-x86_64-pc-windows-msvc.zip` = `f9c2186de5f92a05160c41a945e62cc92699f1965da8ca83212637be3d0159d9` (`SHA256SUMS.txt` PASS for all 5 assets; `sbom.cdx.json` CycloneDX 1.6 verified)
- SmartScreen/Defender prompt and outcome: Mark-of-the-Web `Zone.Identifier` (ZoneId=3) set on `separately.exe`; the non-interactive hosted runner executed `separately --version` and `separately doctor` without a SmartScreen prompt; Authenticode status `NotSigned` (disclosed unsigned `v0.3.0`). No interactive SmartScreen dialog was observed.
- `separately --version` / `separately doctor`: `separately 0.3.0`; doctor exit 0 (`recipes: 7 valid`, `shell: cmd.exe`, `powershell` ok)
- Tray binary tested (release zip or local build): v0.3.0 release `separately.exe` extracted from `separately-v0.3.0-x86_64-pc-windows-msvc.zip` (rehearsal run 51696334119; unsigned)
- Tray measure conditions: GitHub-hosted `windows-latest` runner, Microsoft Windows Server 2025 Datacenter Build 26100 AMD64, 5 seconds after launch with no interaction
- Tray menu, outside-click dismissal, Create, Launch, Purge, Quit: the tray process stayed alive through the 5-second idle measurement; menu model and Create/Launch/Purge/status/disk actions are covered by `tests/tray.rs` passing in `ci.yml` on `windows-latest`. Manual right-click/outside-click dismissal and Quit menu interaction were not automated.
- Running/stopped state and disk-usage updates: verified by `tests/tray.rs` in `ci.yml` (Windows)
- Idle WorkingSet64 after 5 seconds (build/target/conditions above): 9.37 MB (gate < 30 MB: PASS)
- Idle PrivateMemorySize64 after 5 seconds (build/target/conditions above): 1.52 MB
- Evidence: Windows release verification run <https://github.com/smresponsibilities/separately/actions/runs/51704126921> (job 159832345013, commit `5e15974`)

## VS Code — Windows (hosted CI)

- Verification tier: ci_real_app (records only; `physical_verified` pending real hardware)
- OS build: Microsoft Windows Server 2025 Datacenter Build 26100 (AMD64), GitHub-hosted `windows-latest`
- App version: 1.151.1 (official portable `win32-x64-archive` zip)
- Test date: 2026-12-25
- Taskbar/dock pin and relaunch: distinct live `AppUserModelId` windows confirmed on initial launch and reopen by the real-app E2E (`initial_window_evidence: distinct-aumid-windows`, `reopen_window_evidence: distinct-aumid-windows`). Manual taskbar pin-click/relaunch was not performed.
- Persistent session after relaunch: pass — per-profile `state.vscdb`, seeded settings, and session marker survive stop and reopen
- Link + diff after atomic save: pass — release binary `link`/`diff` reported `linked`; replacing the profile `User/settings.json` via temp file + rename reported `diverged`. First-run OAuth warning and `ack-oauth` suppression pass in `tests/link_diff.rs` on Windows CI.
- Clean purge: pass — profile directory, `.lnk`, and `HKCU\Software\Classes\AppUserModelId\Separately.vscode.work` removed; shared source file remained intact; E2E also confirmed shared source preserved after purging alpha and beta
- Upstream app update survival: not tested on hosted CI
- Evidence: Windows release verification run <https://github.com/smresponsibilities/separately/actions/runs/51704126921> (job 159832345013); real-app E2E run <https://github.com/smresponsibilities/separately/actions/runs/51701671266> (job 159825247374, artifact `vscode-desktop-receipt-Windows` 17814888719); CI run for commit `debd3e5`

## Other apps — Windows

- Cursor: not installed on the hosted runner; remains `untested`.
- Discord: not installed on the hosted runner; remains `untested`.
- Claude Desktop (MSIX): not installed on the hosted runner; remains `untested`, and Job Object containment plus stamped AUMID/icon retention after launcher exit remain unverified.

No recipe is promoted to `physical_verified` from this hosted CI evidence. VS Code
stays `ci_real_app` for `verified_os: [windows, linux, macos]` in
[`docs/verification/vscode.md`](vscode.md) until a physical-machine pass is
recorded.
