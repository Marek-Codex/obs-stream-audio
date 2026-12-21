$ErrorActionPreference = "Stop"

# Refuse to overwrite while OBS holds the plugin DLL open.
$ObsProc = Get-Process obs64 -ErrorAction SilentlyContinue
if ($ObsProc) {
    Write-Host "OBS Studio is currently running (PID: $($ObsProc.Id -join ', '))." -ForegroundColor Red
    Write-Host "Please close OBS Studio first, then re-run this script." -ForegroundColor Yellow
    exit 1
}

$UserPath = [Environment]::GetEnvironmentVariable("Path", "User")
if ($UserPath) {
    foreach ($entry in ($UserPath -split ";")) {
        if ($entry -and (Test-Path $entry) -and ($env:PATH -notlike "*$entry*")) {
            $env:PATH = "$entry;$env:PATH"
        }
    }
}
$CargoBin = Join-Path $env:USERPROFILE ".cargo\bin"
if ((Test-Path $CargoBin) -and ($env:PATH -notlike "*$CargoBin*")) {
    $env:PATH = "$CargoBin;$env:PATH"
}

$ProjectRoot = $PSScriptRoot
Push-Location $ProjectRoot
try {
    Write-Host "Building obs-stream-audio (release)..." -ForegroundColor Cyan
    cargo build --release
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build --release failed with exit code $LASTEXITCODE"
    }

    $SourceDll = Join-Path $ProjectRoot "target\release\obs_stream_audio.dll"
    $SourceManifest = Join-Path $ProjectRoot "data\manifest.json"
    if (-not (Test-Path $SourceDll) -or (Get-Item $SourceDll).Length -le 0) {
        throw "Expected non-empty DLL not found at $SourceDll"
    }
    if (-not (Test-Path $SourceManifest) -or (Get-Item $SourceManifest).Length -le 0) {
        throw "Expected non-empty manifest not found at $SourceManifest"
    }
    $ExpectedHash = (Get-FileHash -Path $SourceDll -Algorithm SHA256).Hash

    $PluginsRoot = "C:\ProgramData\obs-studio\plugins"
    $PluginDir = Join-Path $PluginsRoot "obs-stream-audio"
    $StagingDir = Join-Path $PluginsRoot "obs-stream-audio.__staging_new"
    $PrevSuiteBak = Join-Path $PluginsRoot "obs-stream-audio.__prev_bak"
    $DestDll = Join-Path $PluginDir "obs-stream-audio.dll"
    $DestManifest = Join-Path $PluginDir "data\manifest.json"

    $StagedBackups = @()
    $PrevSuiteMoved = $false
    $NewSuitePlaced = $false
    try {
        if (Test-Path $StagingDir) { Remove-Item -Path $StagingDir -Recurse -Force }
        New-Item -ItemType Directory -Path (Join-Path $StagingDir "data") -Force | Out-Null
        $StageDll = Join-Path $StagingDir "obs-stream-audio.dll"
        $StageManifest = Join-Path $StagingDir "data\manifest.json"
        Copy-Item -Path $SourceDll -Destination $StageDll -Force
        Copy-Item -Path $SourceManifest -Destination $StageManifest -Force
        if ((Get-FileHash -Path $StageDll -Algorithm SHA256).Hash -ne $ExpectedHash) {
            throw "SHA-256 verification failed for staged obs-stream-audio.dll"
        }
        if ((Get-Item $StageManifest).Length -le 0) {
            throw "Staged manifest.json is empty"
        }

        foreach ($old in @("obs-vocal-clarity", "obs-music-bed")) {
            $oldDir = Join-Path $PluginsRoot $old
            if (Test-Path $oldDir) {
                $bakDir = "$oldDir.__migrating_bak"
                if (Test-Path $bakDir) {
                    Remove-Item -Path $bakDir -Recurse -Force
                }
                Write-Host "Staging standalone $old for recoverable migration..." -ForegroundColor Yellow
                Move-Item -Path $oldDir -Destination $bakDir -Force
                $StagedBackups += @{ Name = $old; Orig = $oldDir; Bak = $bakDir }
            }
        }

        if (Test-Path $PluginDir) {
            if (Test-Path $PrevSuiteBak) { Remove-Item -Path $PrevSuiteBak -Recurse -Force }
            Move-Item -Path $PluginDir -Destination $PrevSuiteBak -Force
            $PrevSuiteMoved = $true
        }

        Move-Item -Path $StagingDir -Destination $PluginDir -Force
        $NewSuitePlaced = $true

        if (-not (Test-Path $DestDll) -or -not (Test-Path $DestManifest)) {
            throw "Installed obs-stream-audio files could not be verified"
        }
        if ((Get-FileHash -Path $DestDll -Algorithm SHA256).Hash -ne $ExpectedHash) {
            throw "SHA-256 verification failed after directory swap"
        }

        if ($PrevSuiteMoved -and (Test-Path $PrevSuiteBak)) {
            Remove-Item -Path $PrevSuiteBak -Recurse -Force
        }
        foreach ($b in $StagedBackups) {
            if (Test-Path $b.Bak) {
                Remove-Item -Path $b.Bak -Recurse -Force
            }
            Write-Host "Migrated standalone $($b.Name) -> obs-stream-audio (all scene filter IDs & settings preserved)." -ForegroundColor Yellow
        }
    } catch {
        if ($NewSuitePlaced -and (Test-Path $PluginDir)) {
            Remove-Item -Path $PluginDir -Recurse -Force -ErrorAction SilentlyContinue
        }
        if ($PrevSuiteMoved -and (Test-Path $PrevSuiteBak) -and -not (Test-Path $PluginDir)) {
            Move-Item -Path $PrevSuiteBak -Destination $PluginDir -Force -ErrorAction SilentlyContinue
            Write-Host "Restored previous obs-stream-audio directory after failed upgrade." -ForegroundColor Yellow
        }
        if (Test-Path $StagingDir) {
            Remove-Item -Path $StagingDir -Recurse -Force -ErrorAction SilentlyContinue
        }
        foreach ($b in $StagedBackups) {
            if ((Test-Path $b.Bak) -and -not (Test-Path $b.Orig)) {
                Move-Item -Path $b.Bak -Destination $b.Orig -Force -ErrorAction SilentlyContinue
                Write-Host "Restored standalone $($b.Name) after failed install." -ForegroundColor Yellow
            }
        }
        throw
    }

    Write-Host "Installed Stream Audio Suite v1.0.3 to:" -ForegroundColor Green
    Write-Host "  DLL:      $DestDll"
    Write-Host "  Manifest: $DestManifest"
    Write-Host "Restart OBS Studio. Your '+' Audio Filters menu will now show:" -ForegroundColor Yellow
    Write-Host "  - Vocal Clarity (-5.0 dB)"
    Write-Host "  - Voice Chat (-10.0 dB)"
    Write-Host "  - Media & Alerts (-10.0 dB)"
    Write-Host "  - Game Audio (-15.0 dB)"
    Write-Host "  - Music Bed (-25.0 dB)"
} finally {
    Pop-Location
}
