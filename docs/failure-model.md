# Failure model

Separately touches user profiles, shortcuts, and OS config directories. Silent partial failure is the worst outcome available to it, because it makes users log into, or wipe, the wrong account. So failure is engineered like a feature: named, typed, coded, and reversible.

## Exit-code taxonomy

Every failure maps to one code and one remediation line on stderr. Success prints to stdout and exits `0`.

| Code | Class | Behaviour |
| --- | --- | --- |
| `0` | Success | Action completed *and* verified |
| `10` | `BINARY_NOT_FOUND` | App not at the recipe's paths; print checked paths + `--binary-path` hint |
| `11` | `ENV_UNSUPPORTED` | Missing `bwrap`, restricted `CONFIG_USER_NS`/AppArmor userns, missing Win32 shell API. Never fall back to unsandboxed launch |
| `20` | `APP_UNSUPPORTED` | Recipe is `unsupported` (MS Teams, sandboxed App Store container). Refuse rather than corrupt the primary session |
| `21` | `ISOLATION_BREACH_RISK` | Auth/cookie path linked, or two profiles on one `data_dir`. Hard fail unless `--force-unsafe` |
| `30` | `PROFILE_LOCKED` | Profile running during `remove --purge` or migration; no destructive delete while PIDs are live |
| `31` | `PARTIAL_SETUP_ROLLED_BACK` | Shortcut, icon, or `profiles.json` write failed mid-create; all artifacts from that attempt were removed |

Codes are part of the public interface: scripts and the tray branch on them, so they are never renumbered. New classes take new codes. `2` is reserved for CLI usage errors.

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
- **Bounded `--purge`.** Canonicalize before deleting, then assert the path is strictly nested under `separately_data_root/profiles/<app>/<profile>/` and is never `$HOME`, `%APPDATA%`, or a symlink resolving outside the managed root.
- **Crash and orphan hygiene.** `--die-with-parent` for `bwrap`, Job Objects (or process-handle waits) for the Windows stamper, lifecycle-bound `xdg-dbus-proxy`. Killing a profile or crashing `separately` leaves no ghost processes.
- **Upstream drift.** When an app moves its executable (Squirrel/MSIX versioned paths such as `app-1.0.9xxx`), catch the stale cached path on launch, re-run the locator once, update the cache, and only fail with `10` if re-discovery also misses.

## Rules for new code

1. A new failure mode gets a `Failure` variant and a remediation line before it gets a `?`.
2. No `unwrap`/`expect` on anything that depends on the host: environment, filesystem, registry, or process table.
3. Nothing in `core` or `platform` calls `exit` or prints; both return typed failures.
4. When a destructive operation cannot verify its precondition, it refuses with the matching code rather than proceeding.

## Where `v0.0.1` stands

The current single crate reports every error as `Result<_, String>` and exits `1`, so the taxonomy above is not yet observable: unsupported apps (exit `20`), missing binaries (exit `10`), and unsafe links (exit `21`) are indistinguishable. `add` is not transactional; `remove --purge` neither canonicalizes nor checks for a running profile; the `bwrap` command has no `--die-with-parent` and still binds the host root read-only.

SEP-002 through SEP-004 carry that work; the invariants above are the definition of done for them.
