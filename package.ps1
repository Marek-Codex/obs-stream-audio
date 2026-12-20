param(
    [switch]$SkipTests
)

$ErrorActionPreference = "Stop"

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
    # Read version dynamically from Cargo.toml.
    $CargoToml = Get-Content (Join-Path $ProjectRoot "Cargo.toml") -Raw
    if ($CargoToml -match '(?m)^version\s*=\s*"([^"]+)"') {
        $Version = $Matches[1]
    } else {
        throw "Could not parse package version from Cargo.toml"
    }
    Write-Host "Packaging OBS Stream Audio Suite v$Version..." -ForegroundColor Cyan

    if (-not $SkipTests) {
        Write-Host "Running cargo test --release..." -ForegroundColor Cyan
        cargo test --release
        if ($LASTEXITCODE -ne 0) {
            throw "cargo test --release failed with exit code $LASTEXITCODE"
        }
    }

    Write-Host "Building cargo build --release..." -ForegroundColor Cyan
    cargo build --release
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build --release failed with exit code $LASTEXITCODE"
    }

    $SourceDll = Join-Path $ProjectRoot "target\release\obs_stream_audio.dll"
    $SourceManifest = Join-Path $ProjectRoot "data\manifest.json"
    $SourceReadme = Join-Path $ProjectRoot "README.md"
    $SourceLicense = Join-Path $ProjectRoot "LICENSE"
    $SourceInstallTxt = Join-Path $ProjectRoot "installer\INSTALL.txt"
    $IssScript = Join-Path $ProjectRoot "installer\obs-stream-audio.iss"

    if (-not (Test-Path $SourceDll)) {
        throw "Expected DLL not found at $SourceDll"
    }

    $DistDir = Join-Path $ProjectRoot "dist"
    $StageDir = Join-Path $DistDir "stage"
    $StagePluginDir = Join-Path $StageDir "obs-stream-audio"
    $StageDataDir = Join-Path $StagePluginDir "data"

    New-Item -ItemType Directory -Path $DistDir -Force | Out-Null
    # Clean previous release binaries so stale versions don't linger in dist\.
    Get-ChildItem -Path (Join-Path $DistDir "*") -Include "obs-stream-audio-*.zip", "obs-stream-audio-*.exe" -File | Remove-Item -Force
    if (Test-Path $StageDir) {
        Remove-Item -Path $StageDir -Recurse -Force
    }
    New-Item -ItemType Directory -Path $StageDataDir -Force | Out-Null

    Copy-Item -Path $SourceDll -Destination (Join-Path $StagePluginDir "obs-stream-audio.dll") -Force
    Copy-Item -Path $SourceManifest -Destination (Join-Path $StageDataDir "manifest.json") -Force
    Copy-Item -Path $SourceReadme -Destination (Join-Path $StageDir "README.md") -Force
    Copy-Item -Path $SourceLicense -Destination (Join-Path $StageDir "LICENSE") -Force
    Copy-Item -Path $SourceInstallTxt -Destination (Join-Path $StageDir "INSTALL.txt") -Force

    $ZipName = "obs-stream-audio-$Version-windows-x64.zip"
    $ZipPath = Join-Path $DistDir $ZipName
    Write-Host "Creating portable ZIP: $ZipName..." -ForegroundColor Cyan
    Compress-Archive -Path (Join-Path $StageDir "*") -DestinationPath $ZipPath -CompressionLevel Optimal -Force

    # Locate Inno Setup compiler (ISCC.exe).
    $Iscc = $null
    $CmdIscc = Get-Command iscc -ErrorAction SilentlyContinue
    if ($CmdIscc) {
        $Iscc = $CmdIscc.Source
    } else {
        foreach ($candidate in @(
            "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe",
            "C:\Program Files (x86)\Inno Setup 6\ISCC.exe",
            "C:\Program Files\Inno Setup 6\ISCC.exe"
        )) {
            if (Test-Path $candidate) {
                $Iscc = $candidate
                break
            }
        }
    }
    if (-not $Iscc) {
        throw "Inno Setup compiler (ISCC.exe) not found. Install via: winget install --id JRSoftware.InnoSetup --exact --source winget --scope user"
    }

    Write-Host "Compiling Windows installer with Inno Setup ($Iscc)..." -ForegroundColor Cyan
    & $Iscc "/DMyAppVersion=$Version" $IssScript
    if ($LASTEXITCODE -ne 0) {
        throw "ISCC.exe failed with exit code $LASTEXITCODE"
    }

    $ExeName = "obs-stream-audio-$Version-windows-x64-installer.exe"
    $ExePath = Join-Path $DistDir $ExeName
    if (-not (Test-Path $ExePath)) {
        throw "Expected installer not found at $ExePath"
    }

    # Remove temporary staging directory so dist\ stays spotless.
    Remove-Item -Path $StageDir -Recurse -Force

    # Generate SHA256SUMS.txt.
    $SumsPath = Join-Path $DistDir "SHA256SUMS.txt"
    $SumLines = @()
    foreach ($artifact in @($ZipPath, $ExePath)) {
        $hash = (Get-FileHash -Path $artifact -Algorithm SHA256).Hash.ToLower()
        $fileName = Split-Path -Leaf $artifact
        $SumLines += "$hash  $fileName"
    }
    $SumLines | Set-Content -Path $SumsPath -Encoding ascii

    Write-Host "`nRelease artifacts ready in $DistDir`:" -ForegroundColor Green
    foreach ($artifact in @($ZipPath, $ExePath)) {
        $item = Get-Item $artifact
        $hash = (Get-FileHash -Path $artifact -Algorithm SHA256).Hash.ToLower()
        Write-Host ("  {0} ({1:N2} MB / {2} bytes)" -f $item.Name, ($item.Length / 1MB), $item.Length)
        Write-Host "    SHA256: $hash"
    }
    Write-Host "  SHA256SUMS.txt"
} finally {
    Pop-Location
}
