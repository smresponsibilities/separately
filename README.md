# Separately

Run the same desktop app twice with separate logins and taskbar icons on Windows, Linux, and macOS. Open-source, recipe-driven.

Separately is a CLI-first profile launcher: it launches the installed binary with an isolated profile directory described by an auditable YAML recipe. No account, no telemetry, no subscription. App names are used nominatively for recipes; no affiliation with those apps.

Play/project page: https://shivammahajan.com/separately/

## Status (v0.0.1, in development)

| OS | Launcher | Status |
|---|---|---|
| Linux | `.desktop` entry with unique `StartupWMClass`, badged SVG icon, optional bubblewrap wrapping (`--sandbox`, command construction unit-tested) | Implemented (recipes untested on real installs) |
| macOS | Wrapper `.app` bundle with distinct bundle id | Experimental / untested |
| Windows | `.bat` launcher script | Experimental — distinct taskbar AppUserModelID separation is planned, not yet verified |

Recipes shipped: cursor, vs-code, discord, claude-desktop — all `untested`. microsoft-teams is `unsupported` (single-instance lock; use its built-in account switcher) and is refused with a reason. No recipe is claimed tested yet.

## Install from source

```sh
git clone https://github.com/smresponsibilities/separately
cd separately
cargo install --path .
```

## Usage

```sh
separately list
separately add cursor work --badge '#2563eb'
separately run cursor work --dry-run
separately run cursor work
separately run cursor work --sandbox   # Linux, requires bubblewrap
separately link cursor work --share extensions
separately remove cursor work --purge
```

Profiles live under the OS data dir (`$XDG_DATA_HOME/separately`, `%APPDATA%\separately`, `~/Library/Application Support/separately`; override with `SEPARATELY_HOME`).

On Linux, newly generated menu entries point to the Separately executable
that created them, so a Cargo install does not require the desktop session to
inherit your shell's `PATH`. In-place upgrades keep working at the same path.
If you move the installation, an old menu entry may no longer appear; update
its `TryExec` and `Exec` paths or reinstall at the original location. Do not
remove the profile just to repair a menu entry. The desktop session still
supplies your normal `HOME`, XDG paths, and any `SEPARATELY_HOME` override.

## Recipe format (schema v1)

See `recipes/cursor.yaml`: `id`, `name`, `status` (`untested|tested|unsupported`), executable candidates per OS, `args` template with `{profile_dir}`, `env` overrides, `shareable` config paths, `caveats`. Unsupported recipes must give a `reason` and are refused.

## Plan

- [ROADMAP.md](ROADMAP.md) — architecture target (workspace split) and milestones `v0.0.1` → `v0.4.0` with per-ticket acceptance criteria, plus the scope kill gates.
- [docs/testing.md](docs/testing.md) — the four verification layers: unit/schema, canary app, OS artifacts, physical machine matrix.
- [docs/failure-model.md](docs/failure-model.md) — exit-code taxonomy and the safety invariants every change must preserve.

## Limits

Not a security sandbox (bubblewrap wrapping is optional and not app-tested), not a browser wrapper, and single-instance apps that ignore profile arguments are marked unsupported rather than faked.

MIT licensed.
