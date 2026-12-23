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
