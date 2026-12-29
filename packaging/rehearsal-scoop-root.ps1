# Lay out the already pinned Scoop source like a user-scope installation.
# No network/bootstrap script, execution-policy change, or global install.
function Initialize-RehearsalScoopCore {
    param(
        [Parameter(Mandatory)][string]$ScoopSource,
        [Parameter(Mandatory)][string]$Root
    )
    $source = (Resolve-Path -LiteralPath $ScoopSource -ErrorAction Stop).Path
    $root = [IO.Path]::GetFullPath($Root)
    if (Test-Path -LiteralPath $root) { throw 'Scoop rehearsal root already exists' }
    $required = @('bin/scoop.ps1', 'lib/core.ps1', 'supporting/shims/kiennq/shim.exe')
    foreach ($relative in $required) {
        if (-not (Test-Path -LiteralPath (Join-Path $source $relative) -PathType Leaf)) {
            throw "Pinned Scoop checkout is missing $relative"
        }
    }
    $current = Join-Path $root 'apps/scoop/current'
    New-Item -ItemType Directory -Path $current, (Join-Path $root 'shims'), (Join-Path $root 'buckets') -Force -ErrorAction Stop | Out-Null
    foreach ($entry in Get-ChildItem -LiteralPath $source -Force -ErrorAction Stop) {
        if ($entry.Name -ceq '.git') { continue }
        Copy-Item -LiteralPath $entry.FullName -Destination $current -Recurse -Force -ErrorAction Stop
    }
    foreach ($relative in $required) {
        $original = (Get-FileHash -LiteralPath (Join-Path $source $relative) -Algorithm SHA256 -ErrorAction Stop).Hash
        $installed = (Get-FileHash -LiteralPath (Join-Path $current $relative) -Algorithm SHA256 -ErrorAction Stop).Hash
        if ($original -cne $installed) { throw "Staged Scoop core changed $relative" }
    }
    Join-Path $current 'bin/scoop.ps1'
}
