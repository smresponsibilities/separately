# Testing Separately

Proprietary apps (Discord, Claude, Cursor) cannot be bundled or logged into inside GitHub Actions. Isolation is therefore proven in four deterministic layers, and the last one is the only human step.

## Layer 1 — Unit and schema tests (offline, every commit)

- **Recipe conformance.** Every file in `recipes/` validates against `recipe-v1.schema.json`. Additionally enforce: unique `id`, valid semver constraints, no unescaped shell metacharacters in `flags`/`args`, and mandatory `oauth_mode` + `limitations`.
- **Golden command snapshots.** Snapshot the exact argv and env map from `separately plan --dry-run` per OS. Argument order is part of the contract: `bubblewrap` binds in sequence, so a reordered bind is a behaviour change and must fail.
- **Icon determinism.** Hash generated `.ico`/`.png` output from a fixed synthetic PNG fixture, so Windows, Linux, and macOS runners produce the same bytes.
- **Denylist tests.** `separately link` rejects path traversal (`../Cookies`), symlink escapes, and auth/cookie files on every OS path separator.

## Layer 2 — Canary app integration harness (in CI)

`fixtures/canary-app` is a ~100-line Rust binary that behaves like a real desktop app on all three runners:

- Takes `--user-data-dir` (or falls back to `$APPDATA`/`$HOME`) and holds a **single-instance lockfile** inside it. A second launch with the same data dir prints `LOCK_COLLISION` and exits `1`.
- Writes a sentinel (`account=work` vs `account=personal`) to its isolated state folder and reads a shared `settings.json`.

Scenarios, all asserted in CI:

| # | Scenario | Assertion |
| --- | --- | --- |
| 1 | Launch `canary-app` for `p1` and `p2` concurrently | Both alive, distinct PIDs, non-overlapping directories |
| 2 | Mutate `settings.json` in `p1` | `p2` sees the change when linked; `p1/token.txt` stays invisible to `p2` |
| 3 | Kill `p1` | Lockfile, `xdg-dbus-proxy`, and the Windows AUMID stamper exit within 2 s, no orphans |
| 4 | `separately remove canary p1 --purge` | `p1` data dir and shortcut gone; `p2`, the real `$HOME` and `%APPDATA%` untouched |

## Layer 3 — OS artifact and sandbox verification (headless CI)

- **`windows-latest`** — parse generated `.lnk` files through Shell COM (`IPropertyStore`) and assert `PKEY_AppUserModel_ID` and `RelaunchCommand` match the profile; assert `HKCU\Software\Classes\AppUserModelId\` is cleaned on `--purge`.
- **`ubuntu-latest`** — run `desktop-file-validate` on generated `.desktop` files; launch the canary under real `bwrap` with `xvfb-run` and assert `$REAL_HOME/.ssh` and `$REAL_HOME/.config/secret` return `ENOENT`.
- **`macos-latest`** — `plutil -lint` every generated wrapper `Info.plist` and assert unique `CFBundleIdentifier` values.

## Layer 4 — Physical machine acceptance matrix (pre-release tag gate)

CI proves isolation mechanics, not desktop UX. Ten minutes, real Windows 11 and a Wayland Linux machine, against VS Code, Discord, and Claude Desktop:

1. Pin Profile 1 and Profile 2 to the taskbar/dock, close both, reopen from the pinned icons — they must stay separate and open the right accounts.
2. Start an OAuth login in Profile 2 while Profile 1 runs — the warning or flow must match the documented caveat.
3. Update the upstream app — Profile 2 must still launch without rebuilding.

No release tag without this checklist passing and its result recorded in the release notes.
