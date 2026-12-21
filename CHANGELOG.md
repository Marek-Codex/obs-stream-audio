# Changelog

All notable changes to **OBS Stream Audio Suite** are documented in this file.

## [1.0.3] — 2026-12-21

### Fixed
- **Atomic whole-directory swap (`install.ps1`):** Staged the complete new `obs-stream-audio` directory (`obs-stream-audio.dll` + `data\manifest.json`), verified SHA-256 before moving anything, backed up the previous Suite directory to `.__prev_bak`, and performed a single atomic directory swap — rolling back both the previous Suite install and any standalone plugin folders on failure so competing DLLs can never coexist.
- **Checked `RenameFile` results (Inno Setup):** Verified `RenameFile()` return values during standalone migration and rollback, surfacing clear errors if a rename fails.

## [1.0.2] — 2026-12-21

### Fixed
- **Recoverable standalone migration (`install.ps1`):** Verified non-empty source DLL/manifest and SHA-256 hash before moving files into place, staged existing `obs-vocal-clarity` / `obs-music-bed` folders to `.__migrating_bak`, and only deleted backups after installation verification succeeded (restoring them automatically on any failure).
- **Recoverable standalone migration (Inno Setup):** Renamed standalone folders to `.__migrating_bak` during `ssInstall`, deleted them only after verifying the installed Suite DLL/manifest in `ssPostInstall`, and restored them in `DeinitializeSetup()` if installation failed or aborted.

## [1.0.1] — 2026-12-21

### Fixed
- **Buffer-size-invariant `Vocal Space` smoothing:** Switched `Music Bed` smoothing from fixed per-block `* 0.35` to elapsed-audio-time smoothing (`tau = 30 ms`) so slider response stays consistent across 128–2,048 sample buffers.
- **Silence-gated mono-on-stereo fast-path recovery:** In `Vocal Clarity`, after a transient L/R difference triggers dual-channel DeepFilterNet3, the bank now automatically returns to single-channel processing after `>= 1.0 s` of sustained identical silence (zero mid-speech discontinuity).
- **Standalone plugin migration:** Both `install.ps1` and the Inno Setup installer now detect and cleanly remove conflicting standalone `obs-vocal-clarity` / `obs-music-bed` folders while preserving all saved OBS scene filter settings.
- Added regression unit tests for buffer-invariant smoothing, silence-gated stereo recovery, and an `#[ignore]` independent-stereo (`2× DFN3`) benchmark.

## [1.0.0] — 2026-12-20

### Added
- Initial public release of **OBS Stream Audio Suite** (`Vocal Clarity`, `Voice Chat`, `Media & Alerts`, `Game Audio`, `Music Bed`).
