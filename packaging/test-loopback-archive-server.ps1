# Host-neutral server behavior is unit-tested with a real Python executable.
# Linux gives us disposable PATH aliases without installing anything globally.
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'loopback-archive-server.ps1')
$oldPath = $env:PATH
$lab = Join-Path ([IO.Path]::GetTempPath()) ('separately-loopback-' + [guid]::NewGuid().ToString('N'))
$first = Join-Path $lab 'first python'
$second = Join-Path $lab 'second python'
$archiveDir = Join-Path $lab 'archive'
New-Item -ItemType Directory -Path $first, $second, $archiveDir | Out-Null
$process = $null
try {
    $python = (Get-Command python3 -CommandType Application -TotalCount 1).Source
    $command = 'separately-test-python'
    New-Item -ItemType SymbolicLink -Path (Join-Path $first $command), (Join-Path $second $command) -Target $python | Out-Null
    $env:PATH = "$first$([IO.Path]::PathSeparator)$second$([IO.Path]::PathSeparator)$oldPath"
    $applications = @(Get-Command $command -CommandType Application)
    if ($applications.Count -ne 2) { throw 'Fixture must provide two Python applications on PATH' }

    $listener = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, 0)
    $listener.Start()
    try { $port = $listener.LocalEndpoint.Port } finally { $listener.Stop() }
    $archive = Join-Path $archiveDir 'windows local test.zip'
    [IO.File]::WriteAllBytes($archive, [byte[]](80, 75, 3, 4, 5, 0, 255))
    $probe = Join-Path $lab 'download.zip'
    $hash = (Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash
    $options = @{ Archive = $archive; Port = $port; ProbeDownload = $probe; PythonCommand = $command }

    # This proves checksum mismatch is surfaced and doesn't leave the port busy.
    $failure = $null
    try {
        $unexpected = Start-RehearsalArchiveServer @options -ExpectedSha256 ('0' * 64)
        Stop-RehearsalArchiveServer $unexpected.Process
    } catch { $failure = $_.Exception.Message }
    if ($failure -notlike '*not the checksum-verified*') { throw "Expected wrong-hash refusal; got: $failure" }

    $result = Start-RehearsalArchiveServer @options -ExpectedSha256 $hash
    $process = $result.Process
    if ($process.StartInfo.FileName -cne (Join-Path $first $command) -or
        $result.ServedArchiveSha256 -ne $hash -or
        (Get-FileHash -LiteralPath $probe -Algorithm SHA256).Hash -ne $hash) {
        throw 'Did not launch exactly the first Python application and serve the expected bytes'
    }
    Write-Host 'Loopback proof: two PATH applications, correct executable, wrong-hash refusal, restart, and exact HTTP bytes passed'
} finally {
    Stop-RehearsalArchiveServer $process
    $env:PATH = $oldPath
    Remove-Item -LiteralPath $lab -Recurse
}
