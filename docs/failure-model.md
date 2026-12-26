# Failure model

Separately touches user profiles, shortcuts, and OS config directories. Silent partial failure is the worst outcome available to it, because it makes users log into, or wipe, the wrong account. So failure is engineered like a feature: named, typed, coded, and reversible.

## Exit-code taxonomy

Every failure maps to one code and one remediation line on stderr. Success prints to stdout and exits `0`.

| Code | Class | Behaviour |
| --- | --- | --- |
| `0` | Success | Action completed *and* verified |
| `10` | `BINARY_NOT_FOUND` | App not at the recipe's paths; print checked paths + `--binary-path` hint |
| `11` | `ENV_UNSUPPORTED` | Missing `bwrap`, restricted `CONFIG_USER_NS`/AppArmor userns, missing Win32 shell API. Never fall back to unsandboxed launch |
| `12` | `INVALID_INPUT` | Recipe schema violation (names the field and the line), unknown app id, bad profile slug, missing or duplicate profile |
| `13` | `STORE_CORRUPT` | `profiles.json` is unreadable or invalid; moved aside to `profiles.json.corrupt.<epoch>.bak` and reported, never overwritten |
| `20` | `APP_UNSUPPORTED` | Recipe is `unsupported` (MS Teams, sandboxed App Store container). Refuse rather than corrupt the primary session |
| `21` | `ISOLATION_BREACH_RISK` | Auth/cookie path linked, or a purge target resolving outside the managed root. Hard fail; `--purge` never deletes outside the root |
| `22` | `PROBE_LEAK_DETECTED` | Probe wrote files into the decoy home outside `{profile_dir}` (or breached a sandbox sentinel); report lists every leaked relative path and byte size |
| `23` | `PROBE_SINGLE_INSTANCE_COLLAPSE` | Second concurrent probe instance exited or handed off to the first instead of staying alive with its own PID and state |
| `24` | `PROBE_INCONCLUSIVE` | App crashed before bootstrapping state, wrote zero files to `{profile_dir}`, or timed out before stabilizing |
| `30` | `PROFILE_LOCKED` | Profile running during `remove --purge` or migration; no destructive delete while PIDs are live |
| `31` | `PARTIAL_SETUP_ROLLED_BACK` | Shortcut, icon, or `profiles.json` write failed mid-create; all artifacts from that attempt were removed |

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

- **No silent degradation of isolation.** If a recipe requires `bwrap` and `bwrap` fails — for example Ubuntu's AppArmor restricting unprivileged user namespaces — abort with `11`. Launching the bare app would open the primary account and leak its session.
- **Transactional `add` and `remove`.** Stage profile folders and icons in a temp directory, validate, then commit `profiles.json` through an atomic rename. Any error deletes the staged tree, so no half-broken shortcut or zombie entry survives.
- **Retained data must not be overwritten.** After non-purge removal,
  `add` refuses an existing unregistered profile directory or link with
  `21 RETAINED_PROFILE` before staging. Choose a different name or archive the
  retained folder first. A regular blocking file still returns exit `31`.
- **Bounded `--purge`.** Canonicalize before deleting, then assert the path is strictly nested under `separately_data_root/profiles/<app>/<profile>/` and is never `$HOME`, `%APPDATA%`, or a symlink resolving outside the managed root.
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
- Profiles live in `profiles.json`, written by temp file + rename in the same directory. A corrupt store is moved to `profiles.json.corrupt.<epoch>.bak` (a second corruption keeps the first backup) and reported; `add`/`remove` take a `store.lock`, acquired only through `create_new`, so concurrent runs serialize and stale-lock recovery is exclusive.
- `add` stages the profile in a hidden directory and commits by rename; any failure rolls the stage and the store back with `31`.
- `remove --purge` canonicalizes both the target and the managed `profiles` root (so Windows `\\?\` prefixes compare equal), refuses a target that resolves outside the root with `21`, and refuses while the profile's `lock` names a live PID with `30`. There is no override on purge: it deletes a link by unlinking it and a directory only after the root check, and `remove` without `--purge` drops the entry while leaving external targets alone.
- `run` refuses a missing binary with `10` (listing the paths it checked, `--binary-path` overrides), the sandbox without Linux with `11`, `--stamp-windows` without Windows with `11`, and holds the profile `lock` for the child's lifetime. `run --sandbox` on Linux fails closed with `11` when the `bwrap`/`xdg-dbus-proxy` preflight fails.
- `add` registers the Windows AppUserModelId key after commit and rolls the profile dir and store back with `31` if it cannot; `remove` deletes it. `resolve_executable` refuses a macOS bundle that carries `Contents/_MASReceipt/receipt` with `20` (including a `--binary-path` override), because its container ignores an isolated data dir. VS Code starts are refused with `11` when `VSCODE_PORTABLE`, `VSCODE_APPDATA`, or `VSCODE_DEV` is set, or when a portable-mode `data`/`code-portable-data` marker exists beside the resolved executable; the refusal leaves portable data untouched.

On macOS, `add` rolls back the profile and store with `31` when a wrapper
cannot be published after the profile is committed. It does not overwrite an
occupied bundle location. Removal cleans up only a bundle whose saved
registration and owner record agree with that specific store and profile;
legacy bundles are left alone because their store cannot be verified. On an
existing macOS profile, `wrapper-refresh` creates a separately owned wrapper
for a legacy installation or replaces only the executable of an owned wrapper
in place. A busy profile, symlinked data root, or foreign/stale ownership
receipt is refused. It does not rewrite the profile catalog or its data.

All planned SEP-010 through SEP-043 items are implemented; the remaining gaps are evidence gaps, not missing commands: the SEP-014 window stamper matches windows whose owning PID is in the profile's job object, so a shell-activated MSIX process that leaves the job is not matched by command line yet, and the tray UI's idle RSS target needs measuring on a desktop session. `separately tray` exits `11` without a tray host (no macOS menu bar, Win32 shell failure, or Linux session bus / StatusNotifierWatcher) and its Launch, Purge and Create actions call the same core functions as the CLI.
