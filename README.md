# Separately

Run the same desktop app twice with separate logins on Windows, Linux, and macOS. Taskbar separation depends on the app and platform. Open-source, recipe-driven.

Separately is a CLI-first profile launcher: it launches the installed binary with an isolated profile directory described by an auditable YAML recipe. No account, no telemetry, no subscription. App names are used nominatively for recipes; no affiliation with those apps.

Play/project page: https://shivammahajan.com/separately/

## Status (latest release: [v0.3.0](https://github.com/smresponsibilities/separately/releases/tag/v0.3.0))

| OS | Launcher | Status |
|---|---|---|
| Linux | `.desktop` entry with unique `StartupWMClass`, badged SVG icon, optional bubblewrap wrapping (`--sandbox`, command construction unit-tested) | Launcher artifacts implemented; stock VS Code keeps a shared X11 class and separate taskbar grouping is not supported |
| macOS | Wrapper `.app` bundle with distinct bundle id | Experimental / untested |
| Windows | Per-profile `.lnk` and AppUserModelID registration, with optional live-window stamping | Experimental; physical taskbar verification remains separate |

Bundled recipes carry a separate four-tier verification record: `untested`, `ci_canary`, `ci_real_app`, or `physical_verified`. VS Code is `tested` with verification tier `ci_real_app` on Windows, Linux and macOS, where its official portable-app E2E passes (evidence in `docs/verification/vscode.md`), and every other recipe is `untested`. A GitHub-hosted Windows release-bundle pass is recorded in `docs/verification/2026-12-windows-ci.md`; it does not replace physical hardware verification. CI never promotes a recipe to `physical_verified`; that requires recorded physical-machine evidence. `microsoft-teams` remains unsupported and is refused with a reason.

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
separately probe /path/to/app --verify --try-strategies --write
separately list-recipes
separately doctor --probe-env
separately remove cursor work --purge
separately tray
```

`separately tray` opens a thin native tray menu (notification area on Windows,
menu bar on macOS, StatusNotifierItem on Linux) listing every profile with its
disk usage and live state, with Launch, Purge and quick-create actions. It calls
the same core launch, create and purge functions as the CLI. Linux needs a
StatusNotifierWatcher host (KDE Plasma, XFCE, or a GNOME AppIndicator extension).

Profiles live under the OS data dir (`$XDG_DATA_HOME/separately`, `%APPDATA%\separately`, `~/Library/Application Support/separately`; override with `SEPARATELY_HOME`).

`remove` without `--purge` unregisters a profile but keeps its files. A later
`add` using that same app and profile name refuses to overwrite the retained
folder. Choose a new profile name, or first move the retained folder to a
location you want to keep. Use `remove --purge` only when you intend to delete
a still-registered profile's files.

**VS Code:** Choose a non-portable installation and start from a shell without
`VSCODE_APPDATA`, `VSCODE_PORTABLE`, or `VSCODE_DEV`. These can override its
per-profile data argument. Standard portable archives and app bundles are refused
without modifying them; custom forwarding wrappers may hide the actual installation
layout, so pass the actual installed executable instead.

New macOS profile wrappers remember their own store and recipe directory.
`separately plan <app> <profile> --json` reports the registered wrapper path
(or `null` when it cannot verify one). For a legacy profile or a moved
Separately installation, close the profiled app and run
`separately wrapper-refresh <app> <profile>` from the new executable with the
intended store and recipe directory. It returns the usable wrapper path
without removing the profile or changing account data. A legacy bundle never
recorded its store, so it is left untouched: replace its pinned shortcut with
the newly reported wrapper. Use `separately run <app> <profile>` if an old
wrapper cannot be verified.

On Linux, newly generated menu entries point to the Separately executable
that created them, so a Cargo install does not require the desktop session to
inherit your shell's `PATH`. In-place upgrades keep working at the same path.
If you move the installation, an old menu entry may no longer appear; update
its `TryExec` and `Exec` paths or reinstall at the original location. Do not
remove the profile just to repair a menu entry. The desktop session still
supplies your normal `HOME`, XDG paths, and any `SEPARATELY_HOME` override.

## Recipe format (schema v1)

See `recipes/cursor.yaml`: `id`, `name`, `status` (`untested|tested|unsupported`), required `verification` metadata, executable candidates per OS, `args` template with `{profile_dir}`, `env` overrides, shareable config paths, and caveats. Verification tiers are `untested` (no evidence), `ci_canary` (canary integration passed in CI), `ci_real_app` (real-app E2E passed in CI), and `physical_verified` (physical-machine checklist passed with evidence); CI never promotes to `physical_verified`. `verified_os` lists evidence OSes and `last_verified` is `YYYY-MM` (both empty/null for `untested`). Unsupported recipes must give a `reason` and are refused.

`separately probe` fingerprints an executable or `.app` bundle read-only, can
verify candidate isolation strategies in a sterile decoy home, and writes a
schema-v1 draft recipe for unlisted apps (`verification.tier: untested`,
`shareable_paths: []`). Draft recipes load from
`<config_dir>/separately/recipes/*.yaml` (override `SEPARATELY_RECIPES_DIR`)
alongside the bundled recipes. See [docs/probing-new-apps.md](docs/probing-new-apps.md)
for exit codes, report/progress output, and the community recipe PR flow.

## Plan

- [ROADMAP.md](ROADMAP.md) — architecture target (workspace split) and milestones `v0.0.1` → `v0.4.0` with per-ticket acceptance criteria, plus the scope kill gates.
- [docs/testing.md](docs/testing.md) — the four verification layers: unit/schema, canary app, OS artifacts, physical machine matrix.
- [docs/failure-model.md](docs/failure-model.md) — exit-code taxonomy and the safety invariants every change must preserve.

## Limits

Not a security sandbox (bubblewrap wrapping is optional and not app-tested), not a browser wrapper, and single-instance apps that ignore profile arguments are marked unsupported rather than faked.

MIT licensed.
