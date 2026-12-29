param([string]$PinnedScoop)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'rehearsal-scoop-root.ps1')
$lab = Join-Path ([IO.Path]::GetTempPath()) ('separately-scoop-layout-' + [guid]::NewGuid().ToString('N'))
$fixture = Join-Path $lab 'original checkout'
$root = Join-Path $lab 'user-scope Scoop'
$shim = 'supporting/shims/kiennq/shim.exe'
try {
    New-Item -ItemType Directory -Path (Join-Path $fixture 'bin'), (Join-Path $fixture 'lib'), (Join-Path $fixture 'supporting/shims/kiennq') -Force | Out-Null
    Set-Content -LiteralPath (Join-Path $fixture 'bin/scoop.ps1') -Value 'fixture core'
    Set-Content -LiteralPath (Join-Path $fixture 'lib/core.ps1') -Value 'fixture library'
    $rejected = $false
    try { $null = Initialize-RehearsalScoopCore -ScoopSource $fixture -Root $root }
    catch { $rejected = $_.Exception.Message -like "*missing $shim*" }
    if (-not $rejected -or (Test-Path -LiteralPath $root)) { throw 'Missing upstream shim was not rejected before setup' }

    [IO.File]::WriteAllBytes((Join-Path $fixture $shim), [byte[]](77, 90, 0, 255))
    Set-Content -LiteralPath (Join-Path $fixture '.git') -Value 'should not copy worktree metadata'
    $sources = @($fixture)
    if ($PinnedScoop) { $sources += (Resolve-Path -LiteralPath $PinnedScoop).Path }
    foreach ($source in $sources) {
        $root = Join-Path $lab ('scoop-' + [guid]::NewGuid().ToString('N'))
        $core = Initialize-RehearsalScoopCore -ScoopSource $source -Root $root
        $current = Join-Path $root 'apps/scoop/current'
        if ($core -cne (Join-Path $current 'bin/scoop.ps1') -or
            -not (Test-Path -LiteralPath (Join-Path $root 'buckets') -PathType Container) -or
            -not (Test-Path -LiteralPath (Join-Path $root 'shims') -PathType Container) -or
            (Test-Path -LiteralPath (Join-Path $current '.git')) -or
            (Get-FileHash -LiteralPath (Join-Path $source $shim) -Algorithm SHA256).Hash -cne
                (Get-FileHash -LiteralPath (Join-Path $current $shim) -Algorithm SHA256).Hash) {
            throw 'Pinned Scoop core layout or shim bytes did not survive staging'
        }
        $rejected = $false
        try { $null = Initialize-RehearsalScoopCore -ScoopSource $source -Root $root }
        catch { $rejected = $_.Exception.Message -like '*already exists*' }
        if (-not $rejected) { throw 'An existing Scoop root was not protected' }
    }
    Write-Host "Scoop root proof: $($sources.Count) source(s); exact core/shim, clean buckets and shims, absent shim and reused root rejected"
} finally {
    if (Test-Path -LiteralPath $lab) { Remove-Item -LiteralPath $lab -Recurse -Force }
}
