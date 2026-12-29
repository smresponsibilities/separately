# Build the same Windows ZIP for release and unpublished acceptance.
param(
    [Parameter(Mandatory)]
    [ValidatePattern('\A[0-9]+\.[0-9]+\.[0-9]+(?:[.-][0-9A-Za-z.-]+)?\z')]
    [string]$Version,
    [Parameter(Mandatory)][string]$Binary,
    [Parameter(Mandatory)][string]$OutputDirectory
)
$ErrorActionPreference = 'Stop'
$binaryFile = Get-Item -LiteralPath $Binary
if ($binaryFile.PSIsContainer -or $binaryFile.Name -cne 'separately.exe' -or
    $binaryFile.Length -eq 0 -or $binaryFile.Length -ge 10MB) {
    throw 'Expected a nonempty release separately.exe under 10 MB'
}
$root = Split-Path -Parent $PSScriptRoot
$asset = "separately-v$Version-x86_64-pc-windows-msvc.zip"
$directory = New-Item -ItemType Directory -Force -Path $OutputDirectory
$zip = Join-Path $directory.FullName $asset
Compress-Archive -LiteralPath @($binaryFile.FullName, (Join-Path $root 'LICENSE'), (Join-Path $root 'README.md')) -DestinationPath $zip -Force
$archive = [IO.Compression.ZipFile]::OpenRead($zip)
try {
    $actual = ($archive.Entries.FullName | Sort-Object) -join ','
    if ($actual -cne 'LICENSE,README.md,separately.exe') {
        throw "Unexpected Windows ZIP members: $actual"
    }
    $stream = $archive.GetEntry('separately.exe').Open()
    try {
        $zipBinaryHash = (Get-FileHash -InputStream $stream -Algorithm SHA256).Hash
    } finally {
        $stream.Dispose()
    }
    if ($zipBinaryHash -ne (Get-FileHash -LiteralPath $binaryFile.FullName -Algorithm SHA256).Hash) {
        throw 'Windows ZIP does not contain the supplied binary'
    }
} finally {
    $archive.Dispose()
}
Get-Item -LiteralPath $zip
