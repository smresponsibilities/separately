# Stamps only an unpublished release rehearsal checkout, with its lockfile.
param(
    [Parameter(Mandatory)]
    [ValidatePattern('\A[0-9]+\.[0-9]+\.[0-9]+\z')]
    [string]$Version,
    [Parameter(Mandatory)][string]$SourceCommit
)
$ErrorActionPreference = 'Stop'
if ($SourceCommit -cnotmatch '\A[0-9a-f]{40}\z') { throw 'Expected a full source SHA' }
$actual = & git rev-parse HEAD
if ($LASTEXITCODE -ne 0 -or $actual -cne $SourceCommit) { throw 'Source checkout did not match the requested SHA' }
$dirty = & git status --porcelain --untracked-files=no
if ($LASTEXITCODE -ne 0 -or $dirty) { throw 'Tracked files differ from the exact source checkout' }

$manifestPath = Join-Path (Get-Location) 'Cargo.toml'
$lockPath = Join-Path (Get-Location) 'Cargo.lock'
$manifest = [IO.File]::ReadAllText($manifestPath)
$lock = [IO.File]::ReadAllText($lockPath)
# Cargo permits version keys in other TOML tables, such as a target
# dev-dependency. Only [package] is the binary's source version.
$packageSection = [regex]'(?ms)^[ \t]*\[package\][ \t]*(?:#[^\r\n]*)?\r?\n.*?(?=^[ \t]*\[|\z)'
$manifestName = [regex]'(?m)^name = "separately"(?=\r?$)'
$manifestVersion = [regex]'(?m)^version = "([^"\r\n]+)"(?=\r?$)'
$lockVersion = [regex]'(?m)(^name = "separately"\r?\nversion = ")([^"\r\n]+)(")(?=\r?$)'
$sections = $packageSection.Matches($manifest)
if ($sections.Count -ne 1) { throw 'The manifest must have exactly one explicit [package] table' }
$package = $sections[0]
if ($manifestName.Matches($package.Value).Count -ne 1 -or
    $manifestVersion.Matches($package.Value).Count -ne 1 -or $lockVersion.Matches($lock).Count -ne 1 -or
    $manifestVersion.Match($package.Value).Groups[1].Value -cne $lockVersion.Match($lock).Groups[2].Value) {
    throw 'Manifest and lockfile root versions must be unique and agree'
}
$stampedPackage = $manifestVersion.Replace($package.Value, ('version = "' + $Version + '"'), 1)
$stampedManifest = $manifest.Substring(0, $package.Index) + $stampedPackage +
    $manifest.Substring($package.Index + $package.Length)
[IO.File]::WriteAllText($manifestPath, $stampedManifest)
$lockMatch = $lockVersion.Match($lock)
$stampedLock = $lock.Substring(0, $lockMatch.Index) + $lockMatch.Groups[1].Value + $Version +
    $lockMatch.Groups[3].Value + $lock.Substring($lockMatch.Index + $lockMatch.Length)
[IO.File]::WriteAllText($lockPath, $stampedLock)
Write-Host "Stamped exact checkout $SourceCommit as unpublished version $Version"
