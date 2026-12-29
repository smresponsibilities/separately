$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'windows-package-provenance.ps1')
$lab = Join-Path ([IO.Path]::GetTempPath()) ('separately-win-provenance-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $lab | Out-Null
function Assert-Rejected([scriptblock]$Action, [string]$Message) {
    $failure = $null
    try { & $Action | Out-Null } catch { $failure = $_.Exception.Message }
    if ($failure -cne $Message) { throw "Expected '$Message', got '$failure'" }
}
try {
    $name = 'separately-v0.3.0-x86_64-pc-windows-msvc.zip'
    $zipPath = Join-Path $lab $name
    $manifest = Join-Path $lab 'separately.json'
    $exe = Join-Path $lab 'separately.exe'
    [IO.File]::WriteAllBytes($exe, [byte[]](77, 90, 12, 34, 255))
    Compress-Archive -LiteralPath $exe -DestinationPath $zipPath
    $pinned = (Get-FileHash -LiteralPath $zipPath).Hash.ToLowerInvariant()
    $exeHash = (Get-FileHash -LiteralPath $exe).Hash
    @{ version = '0.3.0'; architecture = @{ '64bit' = @{ url = "http://127.0.0.1:8123/$name"; hash = $pinned; bin = 'separately.exe' } } } |
        ConvertTo-Json -Depth 4 | Set-Content -LiteralPath $manifest -Encoding utf8NoBOM
    $inputs = @{ Archive = $zipPath; Manifest = $manifest; Version = '0.3.0'; Port = 8123; PublishedSha256 = $pinned }
    $valid = Get-RehearsalWindowsArchive @inputs
    if ($valid.ArchiveSha256 -cne $pinned -or $valid.ExecutableSha256 -cne $exeHash) { throw 'Independent ZIP and member checksums must both match' }
    $inputs.Port = 8124
    Assert-Rejected { Get-RehearsalWindowsArchive @inputs } 'Manifest must install this version and checksum from the runner loopback'
    $inputs.Port = 8123
    $stream = [IO.File]::Open($zipPath, [IO.FileMode]::Append)
    try { $stream.WriteByte(255) } finally { $stream.Dispose() }
    Assert-Rejected { Get-RehearsalWindowsArchive @inputs } 'Published Windows release checksum mismatch'
    # A coordinated change to both archive and the fixture manifest cannot override the independent pin.
    $m = Get-Content -Raw -LiteralPath $manifest | ConvertFrom-Json
    $m.architecture.'64bit'.hash = (Get-FileHash -LiteralPath $zipPath).Hash.ToLowerInvariant()
    $m | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath $manifest -Encoding utf8NoBOM
    Assert-Rejected { Get-RehearsalWindowsArchive @inputs } 'Published Windows release checksum mismatch'
    Write-Host 'Windows archive provenance: exact ZIP/member, wrong endpoint, tamper, and independent pin all checked'
} finally { Remove-Item -LiteralPath $lab -Recurse -Force }
