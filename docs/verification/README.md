# Verification evidence

Record one entry per app and OS. Keep exact third-party app versions here, never in `recipes/*.yaml`.

```markdown
## <App> — <OS>
- Verification tier: physical_verified
- OS build: <edition/version/build>
- App version: <exact upstream version>
- Test date: YYYY-MM-DD
- Taskbar/dock pin and relaunch: <pass/fail + notes>
- Persistent session after relaunch: <pass/fail + notes>
- Upstream app update survival: <pass/fail + notes>
- Clean purge (profile, launcher/shortcut, OS identity; shared sources untouched): <pass/fail + notes>
- Evidence: <log, screenshot, or issue/PR link>
```

The four tiers are `untested` (no evidence; `verified_os: []`, `last_verified: null`), `ci_canary` (canary integration passed in CI), `ci_real_app` (real-app E2E passed in CI), and `physical_verified` (the physical checklist passed with this evidence recorded). CI may advance a recipe through `ci_canary` and `ci_real_app`, but never to `physical_verified`.

## Hosted VS Code journey receipt

The real-app workflow uploads one schema-1 JSON per OS, distinct from canary tests.
It records the VS Code version and the last completed stage, not a blanket
platform verdict. Launch and reopen require a renderer log in a session absent
from the prelaunch snapshot and a lock owned by the active launcher. Previous
logs remain untouched, including if a Windows process still holds a file open. A second launch of the same profile and a purge
during use must exit 30 without changing ownership or disturbing the other profile.
After both editors exit, a purge must preserve the separately shared source.

On Windows the receipt reports distinct visible AUMID windows. The final
cleanup probes delete sharing after process shutdown, without mutating files,
before single-attempt purge; a stuck handle is reported by relative path.
On Linux the receipt reports process-owned X11 windows and the actual WM_CLASS comparison; a shared
class is explicitly unsupported for grouping. On macOS both generated wrapper
executables are used, but Dock/window grouping is not measured, so its window
fields are null. None of these receipts verify physical hardware, real sign-in,
pins, or upstream update survival. The disposable settings and state markers
are synthetic; the editor writing its own renderer logs and state DB is the
official VS Code build.
