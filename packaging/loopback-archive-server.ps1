# Serve and attest the exact unpublished Windows package on runner loopback.
function Stop-RehearsalArchiveServer {
    param([Diagnostics.Process]$Process)
    if ($null -eq $Process) { return }
    try {
        if (-not $Process.HasExited) {
            $Process.Kill()
            if (-not $Process.WaitForExit(5000)) { throw 'Loopback package server did not stop' }
        }
    } finally {
        $Process.Dispose()
    }
}

function Start-RehearsalArchiveServer {
    param(
        [Parameter(Mandatory)][string]$Archive,
        [Parameter(Mandatory)][ValidateRange(1, 65535)][int]$Port,
        [Parameter(Mandatory)][ValidatePattern('\A[0-9a-fA-F]{64}\z')][string]$ExpectedSha256,
        [Parameter(Mandatory)][string]$ProbeDownload,
        [string]$PythonCommand = 'python'
    )
    $server = $null
    try {
        $Archive = (Resolve-Path -LiteralPath $Archive -ErrorAction Stop).Path
        $uri = "http://127.0.0.1:$Port/" + [Uri]::EscapeDataString((Split-Path -Leaf $Archive))
        # Applications can have multiple real PATH candidates (e.g. hosted Python
        # followed by WindowsApps). ProcessStartInfo expects one executable path.
        $python = Get-Command -Name $PythonCommand -CommandType Application -TotalCount 1 -ErrorAction Stop
        if ($python.Source -isnot [string] -or -not (Test-Path -LiteralPath $python.Source -PathType Leaf)) {
            throw 'One absolute Python application is required for the loopback package server'
        }
        $info = [Diagnostics.ProcessStartInfo]::new()
        $info.FileName = $python.Source
        $info.UseShellExecute = $false
        foreach ($arg in @('-m', 'http.server', "$Port", '--bind', '127.0.0.1', '--directory', (Split-Path -Parent $Archive))) {
            $info.ArgumentList.Add($arg)
        }
        $server = [Diagnostics.Process]::Start($info)
        $lastError = 'no response'
        $ready = $false
        for ($i = 0; $i -lt 20 -and -not $ready; $i++) {
            if ($server.HasExited) { throw "Loopback package server exited early ($($server.ExitCode))" }
            try {
                Invoke-WebRequest -Uri $uri -OutFile $ProbeDownload -MaximumRedirection 0 -TimeoutSec 1 -ErrorAction Stop
                $ready = $true
            } catch {
                $lastError = $_.Exception.Message
                Start-Sleep -Milliseconds 200
            }
        }
        if (-not $ready -or $server.HasExited) { throw "Unpublished package server failed readiness: $lastError" }
        $servedHash = (Get-FileHash -LiteralPath $ProbeDownload -Algorithm SHA256 -ErrorAction Stop).Hash.ToLowerInvariant()
        if ($servedHash -ne $ExpectedSha256) { throw 'Loopback response was not the checksum-verified release ZIP' }
        [pscustomobject]@{ Process = $server; ServedArchiveSha256 = $servedHash }
    } catch {
        Stop-RehearsalArchiveServer $server
        throw
    }
}
