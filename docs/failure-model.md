# Failure model

Separately touches user profiles, shortcuts, and OS config directories. Silent partial failure is the worst outcome available to it, because it makes users log into, or wipe, the wrong account. So failure is engineered like a feature: named, typed, coded, and reversible.

## Exit-code taxonomy

Every failure maps to one code and one remediation line on stderr. Success prints to stdout and exits `0`.

| Code | Class | Behaviour |
| --- | --- | --- |
| `0` | Success | Action completed *and* verified |
| `2` | `USAGE` | CLI argument syntax error: unknown or duplicate option, missing or empty option value, or unexpected positional argument; printed to stderr with a hint |
| `10` | `BINARY_NOT_FOUND` | App not at the recipe's paths; print checked paths + `--binary-path` hint |
| `11` | `ENV_UNSUPPORTED` | Missing `bwrap`, restricted `CONFIG_USER_NS`/AppArmor userns, missing Win32 shell API. Never fall back to unsandboxed launch |
| `12` | `INVALID_INPUT` | Recipe schema violation (names the field and the line), unknown app id, bad profile slug, missing or duplicate profile |
| `13` | `STORE_CORRUPT` | Invalid catalog contents were backed up to a new `profiles.json.corrupt.<epoch>.bak` before clearing the original under the writer lease |
| `20` | `APP_UNSUPPORTED` | Recipe is `unsupported` (MS Teams, sandboxed App Store container). Refuse rather than corrupt the primary session |
| `21` | `ISOLATION_BREACH_RISK` | Auth/cookie path linked, or a purge target resolving outside the managed root. Hard fail; `--purge` never deletes outside the root |
| `22` | `PROBE_LEAK_DETECTED` | Probe wrote files into the decoy home outside `{profile_dir}` (or breached a sandbox sentinel); report lists every leaked relative path and byte size |
| `23` | `PROBE_SINGLE_INSTANCE_COLLAPSE` | Second concurrent probe instance exited or handed off to the first instead of staying alive with its own PID and state |
| `24` | `PROBE_INCONCLUSIVE` | App crashed before bootstrapping state, wrote zero files to `{profile_dir}`, or timed out before stabilizing |
| `30` | `PROFILE_LOCKED` | Profile running during `remove --purge` or migration; no destructive delete while PIDs are live |
| `31` | `PARTIAL_SETUP_ROLLED_BACK` | Shortcut, icon, or `profiles.json` write failed mid-create; all artifacts from that attempt were removed |
| `32` | `LAUNCHER_UNVERIFIED` | Existing Linux menu did not match its registration; refresh leaves it alone |
| `33` | `LAUNCHER_REFRESH_PENDING` | Verified Linux menu was replaced, but its ownership update could not be finalized; repeat the explicit refresh |

`error[CLASS]` lines with one of those exit codes are Separately's own failures.
`separately run` returns a launched app's exit status unchanged unless the app
exits with `2` or one of Separately's failure codes (`10`–`13`, `20`–`24`,
`30`–`33`); those colliding child codes are mapped to `code + 64` (for example
an app exit `10` becomes `74`), and `run` prints
`note: launched app exited with status 10; returning 74 ...` on stderr. This
keeps the failure-code range unambiguous for scripts and the tray while still
avoiding a silent collision. A child code outside that reserved set (`1`, `5`,
etc.) is passed through unchanged.

Codes are part of the public interface: scripts and the tray branch on them, so they are never renumbered. New classes take new codes. `2` is reserved for CLI usage errors.

Codes `22`, `23`, and `24` are the probe-verification classes defined by
`separately probe --verify` in [docs/roadmap-v0.4.md](roadmap-v0.4.md) and
[docs/probing-new-apps.md](probing-new-apps.md). They are stable parts of the
CLI contract.

Sketch of the shape that makes this enforceable instead of aspirational:

```rust
pub enum Failure {
    BinaryNotFound { app: String, checked: Vec<PathBuf> },
    EnvUnsupported { missing: String, fix: String },
    AppUnsupported { app: String, reason: String },
    IsolationBreachRisk { path: PathBuf, why: &'static str },
    ProfileLocked { profile: PathBuf, pids: Vec<u32> },
    PartialSetupRolledBack { step: &'static str, source: String },
}

impl Failure {
    pub fn code(&self) -> i32 { /* 10, 11, 20, 21, 30, 31 */ }
    pub fn remediation(&self) -> String { /* one actionable line */ }
}
```

`separately-core` returns `Failure`; only `separately-cli` converts it into an exit code and printed text.

## Safety invariants

**Fail closed, never corrupt.**

- **Validate launch options before starting the app.** `plan` and `run`
  reject unknown or repeated options and missing `--binary-path` values
  with exit `2` (`USAGE`). A misspelled `--sandbox` cannot fall back to a
  regular launch. `run --json` requires `--dry-run`. Commands that take no
  options (`list`, `list-recipes`, `tray`) and commands with a fixed option
  set reject unknown flags and extra positional arguments with exit `2`
  instead of silently ignoring them.
- **Reject ambiguous profile edits before changing data.** `add`, `remove`,
  `link`, `unlink`, and `ack-oauth` reject unknown, repeated, or incomplete
  options with exit `2` (`USAGE`). Accept both `--share path` and
  `--share=path`. Only omitting `--share` acts on the default share set
  (`link`) or all registered links (`unlink`); an empty selection never
  broadens an edit.
- **Launch the selected installation.** An explicit relative `--binary-path`
  is resolved against the caller's working directory, not searched on
  `PATH` again. A preview shows the same absolute override without requiring
  an installation; a real launch still requires the selected file. Without an
  override, `plan` and `run --dry-run` resolve the installed candidate the same
  way `run` does and fall back to the first recipe candidate only when none is
  installed. If the Linux sandbox cannot represent that executable's path, it
  stops with `11`.
- **No silent degradation of isolation.** If a recipe requires `bwrap` and `bwrap` fails — for example Ubuntu's AppArmor restricting unprivileged user namespaces — abort with `11`. Launching the bare app would open the primary account and leak its session.
- **Transactional `add` and `remove`.** Stage profile folders and icons in a temp directory, validate, then commit `profiles.json` through an atomic rename. Any error deletes the staged tree, so no half-broken shortcut or zombie entry survives.
- **Retained data must not be overwritten.** After non-purge removal,
  `add` refuses an existing unregistered profile directory or link with
  `21 RETAINED_PROFILE` before staging. Choose a different name or archive the
  retained folder first. A regular blocking file still returns exit `31`.
- **Bounded `--purge`.** Canonicalize before deleting, then assert the path is strictly nested under `separately_data_root/profiles/<app>/<profile>/` and is never `$HOME`, `%APPDATA%`, or a symlink resolving outside the managed root. `remove <app> <profile> --purge --dry-run` validates the same anchored directory chain and prints exact profile/data paths, the native launcher or shortcut path, and the Windows `HKCU\Software\Classes\AppUserModelId\...` key without creating a lock, marker, backup, directory, or registry value.
- **Conservative shared-configuration reuse.** `link` canonicalizes both sides, rejects symlinks and Windows reparse points that escape the allowed root (`FILE_ATTRIBUTE_REPARSE_POINT`, exit `21`), reads source contents from the opened file handle, rejects credential-like text/JSON patterns before staging, and re-verifies identity, length, mtime, and SHA-256 immediately after link creation; a swap or mid-operation mutation rolls back with exit `21`. `diff` re-runs the same detector and prints only `secret_detected`, the relative path, and the rule category (never contents or values). A persistent link cannot guarantee future safety: editing the shared source later can add secrets, so run `diff` or `unlink --copy` first.
- **Removal survives a deleted local recipe.** `remove` and `remove --purge` use the persisted profile catalog entry and store-bound native launcher identity, so a profile created from a local recipe remains removable after that YAML file is deleted.
- **Schema mirrors the validator.** `schemas/recipe-v1.schema.json` requires `detect` and `executables` (non-empty) for supported recipes and a non-empty `reason` for `status: unsupported`, matching the Rust parser's fail-closed rules.
- **Crash and orphan hygiene.** `--die-with-parent` for `bwrap`, Job Objects (or process-handle waits) for the Windows stamper, lifecycle-bound `xdg-dbus-proxy`. Killing a profile or crashing `separately` leaves no ghost processes.
- **Upstream drift.** When an app moves its executable (Squirrel/MSIX versioned paths such as `app-1.0.9xxx`), catch the stale cached path on launch, re-run the locator once, update the cache, and only fail with `10` if re-discovery also misses.

## Rules for new code

1. A new failure mode gets a `Failure` variant and a remediation line before it gets a `?`.
2. No `unwrap`/`expect` on anything that depends on the host: environment, filesystem, registry, or process table.
3. Nothing in `core` or `platform` calls `exit` or prints; both return typed failures.
4. When a destructive operation cannot verify its precondition, it refuses with the matching code rather than proceeding.

## Where `v0.0.1` stood, and what changed

In the first cut every error was `Result<_, String>` and `main` exited `1` for all of them, so the taxonomy was not observable, `add` was not transactional, and `remove --purge` neither canonicalized nor checked for a running profile.

Since SEP-001/SEP-002/SEP-003:

- `Failure` is a typed enum; `separately` prints `error[CLASS]: detail` plus one `hint:` line and exits with `code()`. `INVALID_INPUT` (12) and `STORE_CORRUPT` (13) were added for recipe/input errors and a damaged store; 10, 11, 20, 21, 30 and 31 are as tabled.
- Recipes are schema-v1 strict: required `status` and `oauth_mode`, slug ids, known keys and OSes, and no shell metacharacters in `args`; every rejection names the field and the line.
- Profiles live in `profiles.json`, written by temp file + rename in the same directory. A wrong-type or redirected catalog is refused (exit `21`); an I/O failure is reported without calling it corruption. After re-reading under the writer lease, malformed contents are published as a new `profiles.json.corrupt.<epoch>.bak` (existing backups are never replaced) before the unchanged original can be cleared. Catalog writers serialize through a stable OS-owned `store.lease`, including callers in the same process. A complete `store.lock` marker is published without overwriting a live older marker. On abrupt exit the OS releases the lease, and the next upgraded writer can recover its own marker. Never delete `store.lease` or mix old and new writers while upgrading. An unknown old marker is left untouched; stop old instances before resolving it. Staged catalog files are private and never reuse a pre-existing temporary path.
- `add` stages the profile in a hidden directory and commits by rename; any failure rolls the stage and the store back with `31`.
- `link` checks all requested sources, target identities, parent directories, and overlaps before changing the profile. `--replace` can replace an ordinary file or a known managed link, but never an unrelated link, real directory, special file, or redirected parent. Close the profile first. A normal staging, apply, or catalog failure restores the prior files; a failed restoration or an interruption can leave a `.separately-link-*` recovery directory. Move ordinary directories yourself before linking them.
- `add` rejects redirected managed folders, reserves a fresh profile directory without replacing any existing name, and prepares its files before registering it. Native launcher setup holds only the affected profile’s lease, so a slow installer does not hold the catalog lock or let that profile launch early. Its final catalog update merges into the current records. Rollback removes only the verified launcher, files, and empty directories from that attempt; unrelated files are left untouched.
- Before launching, Separately checks that the profile data is present in its managed directory and publishes its PID marker without overwriting any existing file. Redirected or unrecognized markers are refused (exit `21`), live recognized markers remain locked (exit `30`), and finished runners clear only their own verified marker.
- For non-interactive Linux desktop launches without bubblewrap, a profile
  stays locked while its launched process group still has a live member,
  even if the original executable hands off and exits. An orphan zombie
  does not hold the profile open. This does not track an app that starts a
  new session or leaves its process group. A separate read-only worker lease
  survives a Separately crash when the app or one of its workers keeps the
  inherited descriptor. It is released by the kernel when the last copy is
  closed. Apps that discard inherited descriptors cannot be tracked this way
  after a controller crash. Terminal job control and bubblewrap are unchanged.
- Store and profile leases explicitly unlock when their owning operation ends, after removing its compatibility marker. This prevents a fork’s inherited descriptor from needlessly extending an already finished operation, without releasing a live profile or taking over another owner’s lock.
- `unlink` operates only on recorded shared paths. It refuses unregistered or replaced files and redirected parent folders (exit `21`), holds the profile lifecycle lock (`30` if running), and checks the whole requested set before changing any entry. `--copy` stages a private regular-file copy and keeps the shared original intact. A normal apply or catalog write failure restores the original links; an unrecoverable rollback or a process interruption may leave a `.separately-unlink-*` directory beside the file. The CLI never recursively removes those staging directories.
- `remove --purge` anchors the selected store, examines each managed directory without following symbolic links or Windows reparse points, and refuses redirects, cross-volume paths, or changed identities with exit `21`. A live profile still returns `30`. The directory it actually moves to a private quarantine must match the verified profile before any recursive removal. If removal is interrupted or fails after quarantine, any remaining files stay at the reported location rather than being silently re-registered as a complete profile. `remove` without `--purge` can still drop the catalog entry for a redirected profile without touching the redirected files or using their launcher receipts.
- `run` refuses a missing binary with `10` (listing the paths it checked, `--binary-path` overrides), the sandbox without Linux with `11`, `--stamp-windows` without Windows with `11`, and holds the profile `lock` for the child's lifetime. `run --sandbox` on Linux fails closed with `11` when the `bwrap`/`xdg-dbus-proxy` preflight fails.
- `add` creates a store-bound Windows shortcut and AppUserModelId key after commit. An occupied key is never overwritten; registration failure rolls the new profile directory and store back with `31`. `remove` requires the saved ID and the exact registry owner before deleting a key, and does not delete legacy keys. `resolve_executable` refuses a macOS bundle that carries `Contents/_MASReceipt/receipt` with `20` (including a `--binary-path` override), because its container ignores an isolated data dir. VS Code starts are refused with `11` when `VSCODE_PORTABLE`, `VSCODE_APPDATA`, or `VSCODE_DEV` is set, or when a portable-mode `data`/`code-portable-data` marker exists beside the resolved executable; the refusal leaves portable data untouched.

On Linux, an occupied desktop entry or a filesystem that cannot atomically
publish the entry returns `31`; the new profile and catalog entry are rolled
back. `remove` deletes only the recorded menu file when it still matches the
profile's copy. A legacy or edited menu entry has no matching registration
and is never removed automatically.

On macOS, `add` rolls back the profile and store with `31` when a wrapper
cannot be published after the profile is committed. It does not overwrite an
occupied bundle location. Removal cleans up only a bundle whose saved
registration and owner record agree with that specific store and profile;
legacy bundles are left alone because their store cannot be verified. On an
existing macOS profile, `wrapper-refresh` creates a separately owned wrapper
for a legacy installation or replaces only the executable of an owned wrapper
in place. A busy profile, symlinked data root, or foreign/stale ownership
receipt is refused. It does not rewrite the profile catalog or its data.

All planned SEP-010 through SEP-043 items are implemented; the remaining gaps are evidence gaps, not missing commands: the SEP-014 window stamper matches windows whose owning PID is in the profile's job object, so a shell-activated MSIX process that leaves the job is not matched by command line yet. The tray idle Working Set was measured on GitHub-hosted Windows Server 2025 (`windows-latest`, Windows Server 2025 Datacenter Build 26100 AMD64) with the v0.3.0 release `separately.exe` build (`x86_64-pc-windows-msvc`, rehearsal run 51696334119) at 5 seconds after launch: 9.37 MB Working Set (gate under 30 MB) and 1.52 MB Private in [docs/verification/2026-12-windows-ci.md](verification/2026-12-windows-ci.md); a physical Windows 11 desktop-session measurement remains part of the release checklist. `separately tray` exits `11` without a tray host (no macOS menu bar, Win32 shell failure, or Linux session bus / StatusNotifierWatcher) and its Launch, Purge and Create actions call the same core functions as the CLI.
