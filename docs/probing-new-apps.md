# Probing a new app

`separately probe` inspects a desktop executable or macOS `.app` bundle without
guessing: it fingerprints the framework read-only, then can verify candidate
isolation strategies empirically inside a sterile decoy home before a recipe is
used for a real login. Every step is local, dependency-free, and leaves the
host's real `$HOME` / `%APPDATA%` untouched. `probe --verify` reports
observable decoy-home leaks for the tested launch; it is not a security
certification.

## Step-by-step

1. **Fingerprint first (read-only, zero execution).**

   ```sh
   separately probe /path/to/app
   separately probe /path/to/app --json
   ```

   This prints the resolved binary, framework, confidence, container flags,
   detected OAuth schemes, and ordered candidate strategies with exact marker
   evidence paths. Mac App Store bundles (`Contents/_MASReceipt/receipt`) and
   Linux Flatpak/Snap containers exit `20 APP_UNSUPPORTED` immediately.

2. **Verify candidate strategies in a decoy home.**

   ```sh
   separately probe /path/to/app --verify
   separately probe /path/to/app --verify --timeout 20
   ```

   The verifier launches two concurrent instances against a temporary
   `decoy_home` seeded with `.ssh/probe_sentinel` and `.probe_canary`, overrides
   the app's outer `HOME`/`USERPROFILE`/`APPDATA`/`LOCALAPPDATA`/`XDG_*`/temp
   paths, and runs four phases: bootstrap, dual-instance stability, clean
   teardown, and a recursive pre/post decoy diff.

3. **Run the bounded strategy ladder and emit a draft recipe.**

   ```sh
   separately probe /path/to/app --verify --try-strategies --write
   separately probe /path/to/app --verify --try-strategies --write ./my-app.yaml --id my-app
   ```

   The ladder tests Tier 1 (framework-native flags and env), Tier 2 (flags plus
   OS environment isolation), then Tier 3 (pure OS isolation), stopping at the
   first full pass. If every candidate fails, no recipe is written and the
   highest-signal exit code (`22` > `23` > `24`) is returned with a comparison
   table. Without `--write`, the deterministic schema-v1 YAML is printed to
   stdout.

   Emitted recipes always use `verification.tier: untested`,
   `verified_os: []`, `last_verified: null`, and `shareable_paths: []`; probing
   never claims login persistence or update survival. Draft recipes are saved
   under `<config_dir>/separately/recipes/<id>.yaml` (override with
   `SEPARATELY_RECIPES_DIR`) and are picked up by `add`, `run`, `plan`,
   `list-recipes`, and `doctor`. Invalid local recipes fail closed with exit
   `12 INVALID_INPUT`. An existing output is never overwritten. Choose a new
   filename for a fresh draft, then review it before replacing your recipe.

4. **Capture a structured report and diagnostics.**

   ```sh
   separately probe /path/to/app --verify --try-strategies --report probe-report.json
   separately probe /path/to/app --verify --progress-json
   separately doctor --probe-env
   ```

   `--report` writes a secret-free `schema: 1` JSON report on both success and
   failure (OS version, binary path and SHA-256 prefix, fingerprint, every
   candidate attempt with duration, exit verdict, `leaked_paths`, `os_checks`,
   `warnings`, emitted YAML when passed, and a remediation hint when failed).
   Recipe and report outputs must be different new files. The probe checks
   for existing files before running the app, and publication still refuses a
   destination claimed during the probe. Output is published atomically on
   filesystems that support same-directory hard links; otherwise choose a
   different output directory.
   File contents are never serialized, the host home prefix is redacted to
   `<HOME>`, and environment values whose names match `TOKEN`, `KEY`, `SECRET`,
   or `PASS` are scrubbed. `--progress-json` streams newline-delimited JSON
   events (`phase_start`, `phase_progress`, `candidate_result`,
   `probe_complete`) on stderr. `doctor --probe-env` checks probe prerequisites
   (`bwrap`/`xvfb-run` on Linux, `codesign` on macOS, Win32 Job Objects on
   Windows).

## Exit codes

| Code | Class | Meaning during probing |
| --- | --- | --- |
| `0` | Success | Fingerprint or verification finished; recipe printed/written when requested |
| `2` | `USAGE` | Unknown or duplicate probe option, missing/empty option value, or unexpected positional argument |
| `11` | `ENV_UNSUPPORTED` | Missing prerequisites, including headless Linux with neither `DISPLAY` nor `WAYLAND_DISPLAY` (hint includes `xvfb-run`) |
| `12` | `INVALID_INPUT` | Invalid `--id` or `--timeout` value, emitted recipe, or local recipe YAML |
| `20` | `APP_UNSUPPORTED` | Blocked container: Mac App Store bundle or Flatpak/Snap path/wrapper |
| `22` | `PROBE_LEAK_DETECTED` | The app created or modified files in `decoy_home` outside `{profile_dir}` (or a bwrap sentinel was readable / cfprefsd wrote outside the decoy). Output prints `LEAKED PATHS (outside profile_dir):` with every relative path and byte size |
| `23` | `PROBE_SINGLE_INSTANCE_COLLAPSE` | The second concurrent instance exited early while the first stayed alive, e.g. a global single-instance lock |
| `24` | `PROBE_INCONCLUSIVE` | No files were written to `profile_dir` in time, the app crashed before bootstrap, or teardown left orphans |

## Turning a `22` leak report into a recipe fix

A leak report names each path that escaped the profile, for example
`~/.vscode/cli` or `~/.config/MyApp/cache`. Fix it by adding an environment or
flag override to the recipe so the app writes inside `{profile_dir}`:

- Prefer a framework-native environment variable (for example
  `VSCODE_CLI_DATA_DIR: "{profile_dir}/cli"` or
  `WEBVIEW2_USER_DATA_FOLDER: "{profile_dir}"`).
- Otherwise try the Tier 2 OS environment overrides (`HOME`, `XDG_CONFIG_HOME`,
  `XDG_DATA_HOME`, `XDG_CACHE_HOME`, `XDG_STATE_HOME`, `TMPDIR`/`TEMP`/`TMP`,
  `APPDATA`, `LOCALAPPDATA`) or a flag-specific override.
- If an upstream cache genuinely cannot be redirected (for example VS Code's
  `.vscode/argv.json`), record it in `caveats` instead of claiming zero leaks.
  The verifier tolerates `.vscode/argv.json` as a known non-auth upstream file.

Re-run `separately probe <path> --verify --try-strategies --write` until the
ladder reports the first full pass.

LibreOffice's native launcher can be recognized from the adjacent product
bootstrap file. Its candidate uses
[`-env:UserInstallation`](https://help.libreoffice.org/latest/en-US/text/shared/guide/start_parameters.html)
with `{profile_dir_uri}`, the local profile converted to a percent-escaped
file URL. This avoids falling back to LibreOffice's shared preferences folder.
On Windows, LibreOffice also initializes its default Documents folder during
startup ([tdf#174139](https://bugs.documentfoundation.org/show_bug.cgi?id=174139)).
The candidate gives only that process a profile-owned `USERPROFILE`. It does not
rewrite Windows Known Folder settings or act as an OS sandbox. A successful
probe on a default Windows account does not certify a custom Documents redirect.
Portable/unknown launchers are not inferred from the filename alone, and no
recipe is marked verified from the fingerprint. Keep `--verify` enabled and
check the host-write report on the platform where you will use it.

Firefox's browsing profile and application data are separate. Gecko candidates
replace inherited `MOZ_APP_DATA` and `MOZ_LOCAL_APP_DATA` with profile-owned
paths and set `MOZ_NO_REMOTE=1` alongside `--profile {profile_dir} --no-remote`,
including when the browser has a separate `--profile` argument, so a Windows
launcher does not collapse the second probe instance into the first. The
candidates also set `MOZ_CRASHREPORTER_DISABLE=1` so the crash helper does not
write outside the profile: the
[Firefox 162.0.2 crash helper](https://github.com/mozilla-firefox/firefox/blob/FIREFOX_162_0_2_RELEASE/toolkit/crashreporter/crash_helper_server/src/logging/env.rs)
explicitly ignores `MOZ_APP_DATA` on Windows. A system-scheduled background
agent can still run outside the launch environment and write under the real
user profile. Keep the Windows host-write gate enabled and treat those paths as
unverified, not exclusions.

On Linux, the built-in Telegram launcher also starts the process from its
managed profile directory. Generated Telegram recipes keep the same behavior.
The probe checks the native work-directory capability before generic WebView2
and verifies two live instances, since the native socket is keyed by working
directory, not the embedded webview's data folder. Starting inside the private
profile is still distinct from `-workdir`: the upstream
[legacy migration](https://github.com/telegramdesktop/tdesktop/blob/v7.5.4/Telegram/SourceFiles/logs.cpp)
can otherwise import and remove old files from the directory where the launch
command was invoked. Use explicit file paths if a custom launcher passes files
to Telegram. This is not a Windows host-write guarantee.

## Community recipe PR flow

1. Run the probe and write the draft recipe (and keep the report):

   ```sh
   separately probe <path> --verify --try-strategies --write --report probe-report.json
   ```

2. Move the emitted YAML into `recipes/<id>.yaml` and review it. Keep
   `verification.tier: untested` and `shareable_paths: []` until you have real
   evidence.
3. Manually verify two real account logins, restart persistence, and upstream
   update survival on real hardware.
4. Add an evidence entry in `docs/verification/<date>-<app>-<os>.md` following
   `docs/verification/README.md`, including exact upstream version and OS build.
   Only after that evidence may the recipe be promoted (for example to
   `ci_real_app` or `physical_verified`; CI never promotes to
   `physical_verified`).
5. Open a pull request with the recipe, readiness/evidence notes, and any
   caveats discovered by the probe. Run `separately docs-gen` so the
   compatibility matrix and app pages stay in sync.


### KeePassXC settings

The native KeePassXC strategy requires both `--config` and `--localconfig`,
with separate paths inside the profile. Overriding `HOME` alone does not
reliably move Qt's application-support and cache paths on macOS. The strategy
also gives each profile private temporary paths and, on Linux, a private
cache path so KeePassXC does not use an existing profile's legacy cache during
startup. It does not import or move an existing vault. As with other emitted
recipes, this remains untested until verified; a successful probe does not
override the host-write checks.
