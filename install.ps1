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
    if (-not (Test-Path $SourceDll)) {
        throw "Expected DLL not found at $SourceDll"
    }

    $PluginsRoot = "C:\ProgramData\obs-studio\plugins"
    foreach ($old in @("obs-vocal-clarity", "obs-music-bed")) {
        $oldDir = Join-Path $PluginsRoot $old
        if (Test-Path $oldDir) {
            Write-Host "Migrating standalone $old -> obs-stream-audio (all scene filter IDs & settings preserved)..." -ForegroundColor Yellow
            Remove-Item -Path $oldDir -Recurse -Force
        }
    }

    $PluginDir = Join-Path $PluginsRoot "obs-stream-audio"
    $DataDir = Join-Path $PluginDir "data"
    $DestDll = Join-Path $PluginDir "obs-stream-audio.dll"
    $DestManifest = Join-Path $DataDir "manifest.json"

    New-Item -ItemType Directory -Path $DataDir -Force | Out-Null
    Copy-Item -Path $SourceDll -Destination $DestDll -Force
    Copy-Item -Path $SourceManifest -Destination $DestManifest -Force

    Write-Host "Installed Stream Audio Suite v1.0.1 to:" -ForegroundColor Green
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
