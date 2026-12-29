$ErrorActionPreference = 'Stop'
$stamp = Join-Path $PSScriptRoot 'stamp-rehearsal-version.ps1'
$lab = Join-Path ([IO.Path]::GetTempPath()) ('separately-version-stamp-' + [guid]::NewGuid())
[void][IO.Directory]::CreateDirectory($lab)
Push-Location -LiteralPath $lab
try {
    function Git-Checked {
        $out = & git @args
        if ($LASTEXITCODE -ne 0) { throw ('Git fixture failed: ' + ($args -join ' ')) }
        return $out
    }
    $manifestPath = Join-Path $lab 'Cargo.toml'
    $lockPath = Join-Path $lab 'Cargo.lock'
    $manifest = @'
[target.'cfg(windows)'.dev-dependencies.windows]
version = "0.58"
features = ["Win32_System_Wmi"]

[package] # root version, not the dependency version
name = "separately"
version = "0.0.1"

[dependencies.example]
version = "0.1"
'@
    $lock = @'
version = 4

[[package]]
name = "separately"
version = "0.0.1"

[[package]]
name = "windows"
version = "0.58.0"
'@
    $lf = [string][char]10
    $crlf = [string][char]13 + $lf
    $null = Git-Checked init -q
    $null = Git-Checked config core.autocrlf false
    foreach ($newline in @($lf, $crlf)) {
        $manifestFixture = $manifest.Replace($crlf, $lf).Replace($lf, $newline) + $newline
        $lockFixture = $lock.Replace($crlf, $lf).Replace($lf, $newline) + $newline
        [IO.File]::WriteAllText($manifestPath, $manifestFixture)
        [IO.File]::WriteAllText($lockPath, $lockFixture)
        $null = Git-Checked add Cargo.toml Cargo.lock
        $null = Git-Checked -c user.name=Separately -c user.email=test@example.invalid commit -qm 'fixture source'
        $source = Git-Checked rev-parse HEAD
        & $stamp -Version 0.3.1 -SourceCommit $source
        if ([IO.File]::ReadAllText($manifestPath) -cne $manifestFixture.Replace('version = "0.0.1"', 'version = "0.3.1"') -or
            [IO.File]::ReadAllText($lockPath) -cne $lockFixture.Replace('version = "0.0.1"', 'version = "0.3.1"')) {
            throw 'The rehearsal changed bytes outside the root package versions'
        }
        $refused = $false
        try { & $stamp -Version 0.3.2 -SourceCommit $source }
        catch { $refused = $_.Exception.Message -eq 'Tracked files differ from the exact source checkout' }
        if (-not $refused) { throw 'The rehearsal must reject a dirty tracked checkout' }
    }
    [IO.File]::WriteAllText($manifestPath, $manifest)
    $mismatched = $lock.Replace('version = "0.0.1"', 'version = "0.0.2"')
    [IO.File]::WriteAllText($lockPath, $mismatched)
    $null = Git-Checked add Cargo.toml Cargo.lock
    $null = Git-Checked -c user.name=Separately -c user.email=test@example.invalid commit -qm 'mismatched root version fixture'
    $source = Git-Checked rev-parse HEAD
    $refused = $false
    try { & $stamp -Version 0.3.1 -SourceCommit $source }
    catch { $refused = $_.Exception.Message -eq 'Manifest and lockfile root versions must be unique and agree' }
    if (-not $refused -or [IO.File]::ReadAllText($manifestPath) -cne $manifest -or
        [IO.File]::ReadAllText($lockPath) -cne $mismatched) {
        throw 'A manifest/lock mismatch must be rejected without modifying either file'
    }
    Write-Host 'Package-root version stamping passed for LF and CRLF; dependency versions and the dirty-check gate were preserved'
} finally {
    Pop-Location
    Remove-Item -LiteralPath $lab -Recurse -Force
}
