# Disposable Windows runner only. No public release or package-source writes.
param(
    [Parameter(Mandatory)][string]$Version,
    [Parameter(Mandatory)][string]$SourceCommit,
    [Parameter(Mandatory)][string]$ScoopRoot,
    [Parameter(Mandatory)][string]$Canary,
    [Parameter(Mandatory)][string]$Archive,
    [Parameter(Mandatory)][string]$Manifest,
    [Parameter(Mandatory)][string]$Receipt,
    [string]$BaselineVersion,
    [string]$BaselineArchive,
    [string]$BaselineManifest,
    [string]$BaselineSha256
)
$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -cne 'true' -or $env:RUNNER_OS -cne 'Windows' -or -not $env:RUNNER_TEMP) {
    throw 'Run this lifecycle only on a disposable GitHub Windows runner'
}
. (Join-Path $PSScriptRoot 'loopback-archive-server.ps1')
. (Join-Path $PSScriptRoot 'rehearsal-scoop-root.ps1')
. (Join-Path $PSScriptRoot 'windows-package-provenance.ps1')
$runnerTemp = [IO.Path]::GetFullPath($env:RUNNER_TEMP)
$work = Join-Path $runnerTemp ("separately-package-" + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $work | Out-Null
$env:SCOOP = Join-Path $work 'scoop'
$env:SCOOP_GLOBAL = Join-Path $work 'scoop-global'
$env:XDG_CONFIG_HOME = Join-Path $work 'tool-config'
$env:SEPARATELY_HOME = Join-Path $work 'profile-store'
$env:SEPARATELY_RECIPES_DIR = Join-Path $work 'recipes'
$env:SEPARATELY_APPS_DIR = Join-Path $work 'apps'
New-Item -ItemType Directory -Path $env:SEPARATELY_RECIPES_DIR, $env:SEPARATELY_APPS_DIR | Out-Null
$result = [ordered]@{
    schema = 1
    sourceCommit = $SourceCommit
    expectedVersion = $Version
    installMethod = 'Scoop user-scope local manifest, loopback archive'
    fixture = 'Bundled canary-app test fixture, no vendor sign-in'
    runnerOS = (Get-CimInstance Win32_OperatingSystem).Caption
    runnerBuild = (Get-CimInstance Win32_OperatingSystem).BuildNumber
    stage = 'preflight'
    verified = $false
}
$server = $null
$upgrade = [bool]$BaselineVersion
$profilePaths = [ordered]@{}
function Invoke-Checked {
    param([string]$Program, [string[]]$Arguments)
    $output = & $Program @Arguments
    $code = $LASTEXITCODE
    if ($code -ne 0) { throw "Command failed ($code): $Program $($Arguments -join ' ') [ $output ]" }
    $output
}
function Assert-Installed([string]$ExpectedVersion, [string]$ExpectedExeHash) {
    $prefix = (Invoke-Checked 'pwsh' ($common + @('prefix', 'separately'))).Trim()
    if (-not $prefix.StartsWith($appRoot + '\', [StringComparison]::OrdinalIgnoreCase)) {
        throw 'Installed prefix is outside the disposable Scoop root'
    }
    $versioned = Join-Path $appRoot "$ExpectedVersion\separately.exe"
    foreach ($resolved in @((Join-Path $prefix 'separately.exe'), $versioned)) {
        if ((Get-FileHash -LiteralPath $resolved -Algorithm SHA256).Hash -cne $ExpectedExeHash) {
            throw 'Installed binary differs from the packaged binary'
        }
    }
    if ((Invoke-Checked $shim @('--version')).Trim() -cne "separately $ExpectedVersion") {
        throw 'Scoop shim reported the wrong version'
    }
    $versioned
}
function Assert-CanaryPlan([string]$Name, [switch]$LegacyPreview) {
    $planArgs = @('plan', $appId, $Name, '--json')
    if ($LegacyPreview) {
        # Published v0.3.0 prints the recipe candidate instead of resolving it;
        # pin the fixture explicitly for the baseline preview only.
        $planArgs += @('--binary-path', $Canary)
    }
    $plan = (Invoke-Checked $shim $planArgs | Out-String) | ConvertFrom-Json
    $expectedData = Join-Path $env:SEPARATELY_HOME "profiles\$appId\$Name\data"
    if (-not [string]::Equals([IO.Path]::GetFullPath($plan.binary), $Canary, [StringComparison]::OrdinalIgnoreCase) -or
        -not [string]::Equals([IO.Path]::GetFullPath($plan.data_dir), $expectedData, [StringComparison]::OrdinalIgnoreCase)) {
        throw 'The installed package did not resolve the bundled recipe to the disposable fixture and requested profile'
    }
}
function Assert-Profiles([switch]$ShortcutsUnmodified) {
    if ((Get-FileHash -LiteralPath $catalog -Algorithm SHA256).Hash -cne $catalogHash) { throw 'Package operation changed the profile catalog' }
    foreach ($name in $profilePaths.Keys) {
        $p = $profilePaths[$name]
        if ((Get-FileHash -LiteralPath $p.settings -Algorithm SHA256).Hash -cne $p.settingsHash -or
            (Get-FileHash -LiteralPath $p.token -Algorithm SHA256).Hash -cne $p.tokenHash -or
            ($ShortcutsUnmodified -and (Get-FileHash -LiteralPath $p.shortcut -Algorithm SHA256).Hash -cne $p.shortcutHash)) {
            throw "Package operation changed preserved profile bytes: $name"
        }
    }
}
function Invoke-ProfileShortcuts([string]$ExpectedExeHash, [string]$Token) {
    foreach ($p in $profilePaths.Values) { Remove-Item -LiteralPath $p.token }
    $shell = New-Object -ComObject WScript.Shell
    foreach ($name in @('work', 'home')) {
        $p = $profilePaths[$name]
        if (-not (Test-Path -LiteralPath $p.shortcut -PathType Leaf)) { throw "Profile shortcut does not exist: $name" }
        $resolved = [IO.Path]::GetFullPath($shell.CreateShortcut($p.shortcut).TargetPath)
        if (-not $resolved.StartsWith($appRoot + '\', [StringComparison]::OrdinalIgnoreCase) -or
            (Get-FileHash -LiteralPath $resolved -Algorithm SHA256).Hash -cne $ExpectedExeHash) {
            throw "Preserved shortcut does not target the expected installed package: $name"
        }
        $start = [Diagnostics.ProcessStartInfo]::new()
        $start.FileName = $p.shortcut
        $start.UseShellExecute = $true
        $process = [Diagnostics.Process]::Start($start)
        $limit = [Diagnostics.Stopwatch]::StartNew()
        try {
            while (((-not (Test-Path -LiteralPath $p.token)) -or (Test-Path -LiteralPath $p.lock) -or
                ($null -ne $process -and -not $process.HasExited)) -and $limit.Elapsed.TotalSeconds -lt 20) { Start-Sleep -Milliseconds 100 }
            if ($null -ne $process -and (-not $process.HasExited -or $process.ExitCode -ne 0)) { throw "Native launcher did not exit cleanly: $name" }
        } finally { if ($null -ne $process) { $process.Dispose() } }
        if ((Test-Path -LiteralPath $p.lock) -or
            (Get-Content -LiteralPath $p.token -Raw).Trim() -cne $Token) { throw "Native profile reopen failed: $name" }
        if ((Get-FileHash -LiteralPath $p.settings -Algorithm SHA256).Hash -cne $p.settingsHash) { throw "Reopen altered saved settings: $name" }
        if ($name -ceq 'work' -and (Test-Path -LiteralPath $profilePaths['home'].token)) { throw 'Work shortcut also opened or wrote into Home' }
        if ($name -ceq 'home' -and
            (Get-Item -LiteralPath $profilePaths['work'].token).LastWriteTimeUtc -ne $profilePaths['work'].tokenWritten) { throw 'Home shortcut also wrote into Work' }
        $p.tokenWritten = (Get-Item -LiteralPath $p.token).LastWriteTimeUtc
        $p.tokenHash = (Get-FileHash -LiteralPath $p.token -Algorithm SHA256).Hash
        $name
    }
}
try {
    if ($upgrade -ne [bool]$BaselineArchive -or $upgrade -ne [bool]$BaselineManifest -or
        $upgrade -ne [bool]$BaselineSha256 -or ($upgrade -and [version]$BaselineVersion -ge [version]$Version)) {
        throw 'Provide all published baseline inputs, and an older baseline version'
    }
    $Manifest = (Resolve-Path -LiteralPath $Manifest).Path
    $Canary = (Resolve-Path -LiteralPath $Canary).Path
    $result.scoopCommit = (Invoke-Checked 'git' @('-C', $ScoopRoot, 'rev-parse', 'HEAD')).Trim()
    if ($result.scoopCommit -cne 'e6aa3b366bdee8ed138c1e0f7b85192ebdd35d0f') { throw 'Unexpected Scoop source' }
    $port = 8123
    $candidate = Get-RehearsalWindowsArchive -Archive $Archive -Manifest $Manifest -Version $Version -Port $port
    $result.packageSha256 = $candidate.ArchiveSha256
    $result.zipExecutableSha256 = $candidate.ExecutableSha256
    $first = $candidate
    $firstManifest = $Manifest
    $firstVersion = $Version
    if ($upgrade) {
        $first = Get-RehearsalWindowsArchive -Archive $BaselineArchive -Manifest $BaselineManifest -Version $BaselineVersion -Port $port -PublishedSha256 $BaselineSha256
        $firstManifest = (Resolve-Path -LiteralPath $BaselineManifest).Path
        $firstVersion = $BaselineVersion
        $result.baselineVersion = $BaselineVersion
        $result.baselineArchiveSha256 = $first.ArchiveSha256
        $result.baselineExecutableSha256 = $first.ExecutableSha256
        if ($first.ExecutableSha256 -ceq $candidate.ExecutableSha256) { throw 'Expected different released and candidate binaries' }
    }

    $result.stage = 'prepare-pinned-scoop-core'
    $scoop = Initialize-RehearsalScoopCore -ScoopSource $ScoopRoot -Root $env:SCOOP
    $result.scoopCoreLayoutVerified = $true

    $result.stage = 'serve-checksummed-archives'
    $served = Join-Path $work 'archives'
    $manifests = Join-Path $work 'manifests'
    New-Item -ItemType Directory -Path $served, $manifests | Out-Null
    $candidateServed = Join-Path $served $candidate.Name
    Copy-Item -LiteralPath $candidate.Path -Destination $candidateServed
    if ($upgrade) { Copy-Item -LiteralPath $first.Path -Destination (Join-Path $served $first.Name) }
    $activeManifest = Join-Path $manifests 'separately.json'
    Copy-Item -LiteralPath $firstManifest -Destination $activeManifest
    $started = Start-RehearsalArchiveServer -Archive (Join-Path $served $first.Name) -Port $port -ExpectedSha256 $first.ArchiveSha256 -ProbeDownload (Join-Path $work 'loopback-verified.zip')
    $server = $started.Process
    $result.servedArchiveSha256 = $started.ServedArchiveSha256

    $result.stage = if ($upgrade) { 'install-published-baseline' } else { 'install' }
    # Separate process: Scoop exit cannot terminate this script.
    $common = @('-NoProfile', '-NonInteractive', '-File', $scoop)
    $shim = Join-Path $env:SCOOP 'shims\separately.exe'
    $appRoot = Join-Path $env:SCOOP 'apps\separately'
    if ((Test-Path -LiteralPath $appRoot) -or (Test-Path -LiteralPath $shim)) { throw 'Expected a fresh package root' }
    Invoke-Checked 'pwsh' ($common + @('install', '--no-update-scoop', '--no-cache', $activeManifest)) | Write-Host
    $installed = Assert-Installed $firstVersion $first.ExecutableSha256
    $result.installedExecutableSha256 = (Get-FileHash -LiteralPath $installed -Algorithm SHA256).Hash
    $result.installedVersion = "separately $firstVersion"
    $appId = 'package-canary'
    $token = 'package-reopen'
    if ($upgrade) {
        # v0.3.0 does not read local recipes. Use only its bundled Cursor command,
        # pointed to the fixture (never invoke the real vendor application).
        $appId = 'cursor'
        $env:LOCALAPPDATA = Join-Path $work 'private-localappdata'
        $fixtureDir = Join-Path $env:LOCALAPPDATA 'Programs\cursor'
        New-Item -ItemType Directory -Path $fixtureDir | Out-Null
        $sourceCanary = $Canary
        $Canary = Join-Path $fixtureDir 'Cursor.exe'
        Copy-Item -LiteralPath $sourceCanary -Destination $Canary
        $env:PATH = "$fixtureDir;$env:PATH"
        $env:CANARY_TOKEN = $token
        Invoke-Checked 'pwsh' ($common + @('config', 'last_update', [DateTime]::Now.ToString('o'))) | Write-Host
    }

    $result.stage = 'create-and-first-launch-two-profiles'
    # The recipe passes a real private data directory to the existing canary executable.
    $recipe = @"
schema: 1
id: package-canary
name: Windows package canary
status: untested
oauth_mode: none
detect:
  windows: ['$Canary']
executables:
  windows: ['$Canary']
args: [--user-data-dir={profile_dir}, --token=package-reopen]
verification:
  tier: untested
  verified_os: []
  last_verified: null
"@
    Set-Content -LiteralPath (Join-Path $env:SEPARATELY_RECIPES_DIR 'package-canary.yaml') -Value $recipe -Encoding utf8NoBOM
    foreach ($name in @('work', 'home')) {
        Invoke-Checked $shim @('add', $appId, $name) | Write-Host
        if ($upgrade) { Assert-CanaryPlan $name -LegacyPreview }
        $dir = Join-Path $env:SEPARATELY_HOME "profiles\$appId\$name"
        $settings = Join-Path $dir 'data\settings.json'
        $tokenPath = Join-Path $dir 'data\token.txt'
        Set-Content -LiteralPath $settings -Value ('{"marker":"' + $name + '-only"}') -Encoding utf8NoBOM
        Invoke-Checked $shim @('run', $appId, $name) | Write-Host
        if ((Get-Content -LiteralPath $tokenPath -Raw).Trim() -cne $token) { throw "Initial launch did not write its own marker: $name" }
        $shortcut = Join-Path $dir "$appId-$name.lnk"
        $profilePaths[$name] = @{
            shortcut = $shortcut
            shortcutHash = (Get-FileHash -LiteralPath $shortcut -Algorithm SHA256).Hash
            token = $tokenPath
            lock = Join-Path $dir 'data\lock'
            settings = $settings
            settingsHash = (Get-FileHash -LiteralPath $settings -Algorithm SHA256).Hash
        }
    }
    $catalog = Join-Path $env:SEPARATELY_HOME 'profiles.json'
    $catalogHash = (Get-FileHash -LiteralPath $catalog -Algorithm SHA256).Hash
    $result.stage = 'reopen-both-native-shortcuts'
    $result.nativeShortcutsReopened = @(Invoke-ProfileShortcuts $first.ExecutableSha256 $token)
    if ($upgrade) {
        $result.baselineNativeShortcutsReopened = $result.nativeShortcutsReopened
        foreach ($p in $profilePaths.Values) { $p.shortcutHash = (Get-FileHash -LiteralPath $p.shortcut -Algorithm SHA256).Hash }
        $result.stage = 'reject-tampered-upgrade-without-uninstalling-baseline'
        Copy-Item -LiteralPath $Manifest -Destination $activeManifest -Force
        $append = [IO.File]::Open($candidateServed, [IO.FileMode]::Append)
        try { $append.WriteByte(255) } finally { $append.Dispose() }
        $probe = Join-Path $work 'tampered-served.zip'
        Invoke-WebRequest -Uri $candidate.Url -OutFile $probe -MaximumRedirection 0 -TimeoutSec 5
        $result.tamperedArchiveSha256 = (Get-FileHash -LiteralPath $probe -Algorithm SHA256).Hash.ToLowerInvariant()
        if ($result.tamperedArchiveSha256 -ceq $candidate.ArchiveSha256) {
            throw 'Tampered archive was not actually served'
        }
        $upgradeArgs = $common + @('update', '--independent', '--no-cache', 'separately')
        try {
            $failedLines = & pwsh @upgradeArgs 2>&1
            $failureExit = $LASTEXITCODE
            $failed = ($failedLines | Out-String)
            $result.tamperedUpgradeExit = $failureExit
            # Scoop reports the hash failure as an ERROR line; some pinned
            # versions still return exit 0. Require the rejection text plus
            # unchanged baseline install/profile bytes below.
            if ($failed -notmatch '(?i)hash check failed|hash does not match') { throw "Expected native Scoop hash rejection (exit $failureExit): $failed" }
            if (Test-Path -LiteralPath (Join-Path $appRoot $Version)) { throw 'Scoop wrote the candidate installation before verifying its hash' }
            $null = Assert-Installed $firstVersion $first.ExecutableSha256
            Assert-Profiles -ShortcutsUnmodified
            $result.tamperedUpgradeRefusedBaselineRetained = $true
        } finally { Copy-Item -LiteralPath $candidate.Path -Destination $candidateServed -Force }

        $result.stage = 'upgrade-in-place-and-check-preserved-bytes'
        $probe = Join-Path $work 'candidate-served.zip'
        Invoke-WebRequest -Uri $candidate.Url -OutFile $probe -MaximumRedirection 0 -TimeoutSec 5
        $result.servedArchiveSha256 = (Get-FileHash -LiteralPath $probe -Algorithm SHA256).Hash.ToLowerInvariant()
        if ($result.servedArchiveSha256 -cne $candidate.ArchiveSha256) { throw 'Restored loopback response differs from the candidate release ZIP' }
        Invoke-Checked 'pwsh' $upgradeArgs | Write-Host
        $installed = Assert-Installed $Version $candidate.ExecutableSha256
        $result.installedExecutableSha256 = (Get-FileHash -LiteralPath $installed -Algorithm SHA256).Hash
        $result.installedVersion = "separately $Version"
        Assert-Profiles -ShortcutsUnmodified
        $result.upgradedInPlacePreservedBothProfiles = $true

        $result.stage = 'old-version-cleanup-and-reopen-original-shortcuts'
        Invoke-Checked 'pwsh' ($common + @('cleanup', 'separately')) | Write-Host
        if (Test-Path -LiteralPath (Join-Path $appRoot $BaselineVersion)) { throw 'Old version still present after normal Scoop cleanup' }
        Assert-Profiles -ShortcutsUnmodified
        # The same unchanged shortcuts must now resolve to candidate bytes, not a surviving v0.3.0 binary.
        foreach ($name in @('work', 'home')) { Assert-CanaryPlan $name }
        $result.nativeShortcutsReopened = @(Invoke-ProfileShortcuts $candidate.ExecutableSha256 $token)
        $result.originalShortcutsReopenedAfterOldVersionCleanup = $true
    }

    $result.stage = 'uninstall-and-preserve-profile-data'
    Invoke-Checked 'pwsh' ($common + @('uninstall', 'separately')) | Write-Host
    if ((Test-Path -LiteralPath $installed) -or (Test-Path -LiteralPath (Join-Path $appRoot $Version)) -or
        (Get-ChildItem -LiteralPath (Join-Path $env:SCOOP 'shims') -Filter 'separately.*' -ErrorAction SilentlyContinue)) {
        throw 'Uninstall left the installed package or shims behind'
    }
    Assert-Profiles
    $result.uninstallPreservedBothProfiles = $true
    $result.stage = 'complete'
    $result.verified = $true
} catch {
    $result.failure = $_.Exception.Message
    throw
} finally {
    Stop-RehearsalArchiveServer $server
    $result | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath $Receipt -Encoding utf8NoBOM
    if ($env:GITHUB_STEP_SUMMARY) {
        "Scoop Windows package lifecycle: $($result.stage); verified=$($result.verified); SHA-256 $($result.packageSha256)" |
            Add-Content -LiteralPath $env:GITHUB_STEP_SUMMARY -Encoding utf8NoBOM
    }
}
