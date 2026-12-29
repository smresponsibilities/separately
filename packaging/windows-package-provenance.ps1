# Verify the release-style manifest against independently pinned bytes before invoking Scoop.
function Get-RehearsalWindowsArchive {
    param(
        [Parameter(Mandatory)][string]$Archive,
        [Parameter(Mandatory)][string]$Manifest,
        [Parameter(Mandatory)][string]$Version,
        [Parameter(Mandatory)][ValidateRange(1,65535)][int]$Port,
        [ValidatePattern('\A[0-9a-f]{64}\z')][string]$PublishedSha256
    )
    $Archive = (Resolve-Path -LiteralPath $Archive -ErrorAction Stop).Path
    $name = Split-Path -Leaf $Archive
    $sha = (Get-FileHash -LiteralPath $Archive -Algorithm SHA256 -ErrorAction Stop).Hash.ToLowerInvariant()
    if ($PublishedSha256 -and $sha -cne $PublishedSha256) { throw 'Published Windows release checksum mismatch' }
    $m = Get-Content -Raw -LiteralPath $Manifest -ErrorAction Stop | ConvertFrom-Json -ErrorAction Stop
    $url = "http://127.0.0.1:$Port/$name"
    $arch = $m.architecture.'64bit'
    if ($name -cne "separately-v$Version-x86_64-pc-windows-msvc.zip" -or $m.version -cne $Version -or
        $arch.url -cne $url -or $arch.hash -cne $sha -or $arch.bin -isnot [string] -or $arch.bin -cne 'separately.exe') {
        throw 'Manifest must install this version and checksum from the runner loopback'
    }
    $zip = [IO.Compression.ZipFile]::OpenRead($Archive)
    try {
        $exes = @($zip.Entries | Where-Object FullName -ieq 'separately.exe')
        if ($exes.Count -ne 1 -or $exes[0].FullName -cne 'separately.exe') { throw 'Expected one root separately.exe in the Windows release archive' }
        $stream = $exes[0].Open()
        try { $exeSha = (Get-FileHash -InputStream $stream -Algorithm SHA256 -ErrorAction Stop).Hash } finally { $stream.Dispose() }
    } finally { $zip.Dispose() }
    [pscustomobject]@{ Path = $Archive; Name = $name; Url = $url; ArchiveSha256 = $sha; ExecutableSha256 = $exeSha }
}
