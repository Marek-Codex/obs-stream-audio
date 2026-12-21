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
    $DataDir = Join-Path $PluginDir "data"
    $DestDll = Join-Path $PluginDir "obs-stream-audio.dll"
    $DestManifest = Join-Path $DataDir "manifest.json"
    $TmpDll = "$DestDll.tmp"
    $TmpManifest = "$DestManifest.tmp"

    $StagedBackups = @()
    try {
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

        New-Item -ItemType Directory -Path $DataDir -Force | Out-Null
        Copy-Item -Path $SourceDll -Destination $TmpDll -Force
        Copy-Item -Path $SourceManifest -Destination $TmpManifest -Force
        if ((Get-FileHash -Path $TmpDll -Algorithm SHA256).Hash -ne $ExpectedHash) {
            throw "SHA-256 verification failed for staged obs-stream-audio.dll"
        }

        Move-Item -Path $TmpDll -Destination $DestDll -Force
        Move-Item -Path $TmpManifest -Destination $DestManifest -Force
        if (-not (Test-Path $DestDll) -or -not (Test-Path $DestManifest)) {
            throw "Installed obs-stream-audio files could not be verified"
        }

        foreach ($b in $StagedBackups) {
            if (Test-Path $b.Bak) {
                Remove-Item -Path $b.Bak -Recurse -Force
            }
            Write-Host "Migrated standalone $($b.Name) -> obs-stream-audio (all scene filter IDs & settings preserved)." -ForegroundColor Yellow
        }
    } catch {
        Remove-Item -Path $TmpDll, $TmpManifest -Force -ErrorAction SilentlyContinue
        foreach ($b in $StagedBackups) {
            if ((Test-Path $b.Bak) -and -not (Test-Path $b.Orig)) {
                Move-Item -Path $b.Bak -Destination $b.Orig -Force
                Write-Host "Restored standalone $($b.Name) after failed install." -ForegroundColor Yellow
            }
        }
        throw
    }

    Write-Host "Installed Stream Audio Suite v1.0.2 to:" -ForegroundColor Green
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
