# Code-signing policy

## Provenance

- Release artifacts are built only by `.github/workflows/release.yml` on
  GitHub Actions from a `v*.*.*` tag (or an explicit `workflow_dispatch`
  rehearsal that does not publish).
- The `publish` job requires all four targets to assemble
  (`targets_complete: true`), the Homebrew, Scoop, and WinGet validation jobs
  to succeed, and a tag push with `rehearsal: false`.
- Every release publishes LF `SHA256SUMS.txt` and a CycloneDX 1.6
  `sbom.cdx.json` generated in the same workflow. Tag-built provenance is the
  source of truth, not local builds.

## Human release approval

- A maintainer runs the physical acceptance checklist in
  [docs/release-checklist.md](release-checklist.md), records the evidence in
  `docs/verification/`, and creates and pushes the annotated release tag by
  hand. Branch pushes never publish a release.
- CI never promotes a recipe to `physical_verified`; only recorded physical
  evidence does.

## Unsigned v0.3.0 disclosure

- `v0.3.0` ships without Authenticode signing. Windows SmartScreen may warn on
  first download; verify the asset against `SHA256SUMS.txt` before running it.
- The GitHub Release notes for `v0.3.0` disclose the unsigned status and that
  SignPath Foundation enrollment follows the first public release (the
  Foundation requires an already-released public project).

## Post-v0.3.0 SignPath enrollment

- Apply to [SignPath Foundation](https://signpath.org/) once `v0.3.0` is live
  publicly, following the onboarding steps in
  [docs/release-checklist.md](release-checklist.md).
- Once enrolled, Windows binaries are signed in `release.yml` with the SignPath
  GitHub Action before packaging, every published Windows asset carries a valid
  Authenticode signature, and unsigned builds remain rehearsal-only.
