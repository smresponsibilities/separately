#!/usr/bin/env python3
"""Fail if any locked runtime dependency lacks SPDX license metadata (SEP-043)."""

import json
import re
import subprocess
import sys

SPDX = re.compile(
    r"^[A-Za-z0-9.+\-() ]+( (AND|OR|WITH) [A-Za-z0-9.+\-() ]+)*$"
)


def main() -> int:
    proc = subprocess.run(
        ["cargo", "metadata", "--format-version", "1"],
        capture_output=True,
        text=True,
    )
    if proc.returncode != 0:
        sys.stderr.write(proc.stderr)
        return 1
    meta = json.loads(proc.stdout)
    workspace = set(meta["workspace_members"])
    ok = 0
    bad = []
    for pkg in sorted(meta["packages"], key=lambda p: (p["name"], p["version"])):
        if pkg["id"] in workspace:
            continue
        name = f"{pkg['name']} {pkg['version']}"
        lic = (pkg.get("license") or "").strip()
        if not lic:
            bad.append(f"{name}: missing license field")
            continue
        normalized = re.sub(r"\s*/\s*", " OR ", lic)
        if not SPDX.match(normalized):
            bad.append(f"{name}: not an SPDX expression ({lic!r})")
            continue
        ok += 1
        print(f"ok   {name}: {lic}")
    if bad:
        sys.stderr.write("license evidence missing or invalid:\n")
        for line in bad:
            sys.stderr.write(f"fail {line}\n")
        return 1
    print(f"ok   license evidence: {ok} locked runtime dependencies")
    return 0


if __name__ == "__main__":
    sys.exit(main())
