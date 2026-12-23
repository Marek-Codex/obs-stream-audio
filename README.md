<div align="center">

# OBS Stream Audio Suite

<img src="https://count.getloli.com/@marek-codex.obs-stream-audio?theme=booru-lewd" alt="README image loads — anime counter" width="480" />

<br />

[![Latest Release](https://img.shields.io/github/v/release/Marek-Codex/obs-stream-audio?style=flat-square&color=3CA0FF&label=Release)](https://github.com/Marek-Codex/obs-stream-audio/releases/latest)
[![Downloads](https://img.shields.io/github/downloads/Marek-Codex/obs-stream-audio/total?style=flat-square&color=A03CFF&label=Downloads)](https://github.com/Marek-Codex/obs-stream-audio/releases)
[![Stars](https://img.shields.io/github/stars/Marek-Codex/obs-stream-audio?style=flat-square&color=F0B35A&label=Stars)](https://github.com/Marek-Codex/obs-stream-audio/stargazers)
![OBS Studio 33+](https://img.shields.io/badge/OBS%20Studio-33%2B-3CA0FF?style=flat-square&logo=obsstudio&logoColor=white)
![Rust](https://img.shields.io/badge/Built%20with-Rust-A03CFF?style=flat-square&logo=rust&logoColor=white)
![Windows x64](https://img.shields.io/badge/Windows-x64-07111C?style=flat-square&logo=windows&logoColor=white)
[![License: MIT](https://img.shields.io/badge/license-MIT-4ED6A7?style=flat-square)](LICENSE)
[![Twitch](https://img.shields.io/badge/Twitch-marekcodex-A03CFF?style=flat-square&logo=twitch&logoColor=white)](https://twitch.tv/marekcodex)
[![Ko-fi](https://img.shields.io/badge/Ko--fi-Support%20Plexus%20Forge-3CA0FF?style=flat-square&logo=kofi&logoColor=white)](https://ko-fi.com/marekcodex)

</div>

A lightweight, set-it-and-forget-it native **OBS Studio 33+** audio filter suite built in pure Rust by **Plexus Forge** (**MarekCodex**).

> This might not be the "purist audio engineer" method everyone would go with — I just got tired of fighting massive OBS filter chains, random VST quirks, and chasing audio issues every stream, so I built five simple native filters that just work out of the box.

Drop one filter on each audio source, tweak a slider if you want, and go live. Zero external VSTs, zero C runtime installs, one standalone DLL.

---

## Out-of-the-Box 5-Tier Stream Mix

Everything defaults to a clean loudness ladder so nothing unexpectedly drowns out what sits above it:

| Audio Source | Filter | Default Ceiling | What It Solves |
| :--- | :--- | :---: | :--- |
| **Mic / Aux** | **`Vocal Clarity`** | **`-5.0 dB`** | One-stop mic filter instead of chaining 5 plugins. |
| **Discord / Party** | **`Voice Chat`** | **`-10.0 dB`** | Levels quiet & loud friends cleanly without double-denoising Discord. |
| **Alerts / TTS / Videos** | **`Media & Alerts`** | **`-10.0 dB`** | Stops surprise loud alerts/clips while keeping quiet ones audible. |
| **Game Capture** | **`Game Audio`** | **`-15.0 dB`** | Pulls up quiet footsteps without boosting menu silence or wrecking direction. |
| **Spotify / Music** | **`Music Bed`** | **`-25.0 dB`** | Keeps background music sitting cleanly under your voice across every song. |

---

## What Each Filter Actually Does

### 1. `Vocal Clarity` (Mic)
Controls: `Clarity %`, `Voice Tone` (`Natural`, `Broadcast`, `Crisp`, `Smooth`), `Noise Suppression` (`Off`, `Light`, `Balanced`, `Strong`), `Auto-Level`, `Output Gain dB`, `Max Level dB`
- **Broadcast-order chain:** HPF first → continuous DeepFilterNet3 → static Voice Tone EQ → K-weighted LUFS auto-leveler → smooth `15 ms` RMS compressor → `3 ms` lookahead limiter.
- Keeps DeepFilterNet3 running continuously to reduce stage-switching artifacts on excited/loud speech, and lazily allocates stereo/resampler buffers only if needed (mono mics on stereo buses use half the RAM; true-stereo mode automatically recovers after 1 s of identical silence).

### 2. `Voice Chat` (Discord / Party Chat)
Controls: `Target Level dB`, `Voice Cleanup %`, `Chat Tone` (`Balanced`, `Smooth`, `Clear`), `Auto-Level Speakers`
- Intentionally **zero neural denoiser** so it doesn't fight Discord's Krisp or Opus compression.
- Fast-adapting multi-speaker K-weighted leveler (`-21 LUFS` target at `-10 dB` ceiling), static headset EQ to tame harsh or muffled mics, smooth anti-scream RMS compression, and a `3 ms` lookahead limiter.

### 3. `Media & Alerts` (Browser Sources / Alerts / TTS / Videos)
Controls: `Target Level dB`, `Sound Polish` (`Transparent`, `Smooth`, `Voice Focus`), `Auto-Level Clips`
- Cuts sub-`30 Hz` DC/meme rumble by default (`Transparent`), runs a fast short-burst K-weighted auto-leveler (`-18` to `+10 dB`), catches sudden spikes with a `12 ms` anti-blast `4:1` compressor, and recovers fast (`50 ms`) after peaks.

### 4. `Game Audio` (FPS / General Games)
Controls: `Max Level dB`, `Quiet Boost %`, `Sound Profile` (`Transparent`, `Footsteps`, `Cinematic`), `Smooth Loud Peaks`
- Replaces stock `Upward Compressor + Limiter` stacks with **noise-floor-gated** upward compression (`-60` to `-50 dBFS` C¹ smoothstep gate so menu silence doesn't pump static).
- **100% stereo-linked** detection so left/right footsteps and distance cues stay intact, plus a smooth RMS downward peak tamer and fast-recovery (`55 ms`) `3 ms` lookahead limiter so gunshots don't duck the game afterward.

### 5. `Music Bed` (Spotify / Background Music)
Controls: `Target Level dB`, `Vocal Space %`, `Music Style` (`Natural`, `Warm`, `Wide`), `Auto-Level Songs`
- Runs slow song-to-song K-weighted leveling **before** EQ so carving vocal space never makes the leveler boost bass back up.
- Uses a mono-safe **Mid/Side vocal pocket** (with `120–150 Hz` Side bass mono-izing) and a `3 ms` lookahead limiter so songs stay tucked cleanly behind your voice instead of ducking in and out.

---

## Installation

### Option A: Windows Installer (Recommended)
1. Download **`obs-stream-audio-1.0.3-windows-x64-installer.exe`** from [Releases](https://github.com/Marek-Codex/obs-stream-audio/releases).
2. Close OBS Studio and run the installer.
   - Checks if OBS is still running before touching files.
   - Detects existing standalone `obs-vocal-clarity` / `obs-music-bed` installs and safely migrates them (all saved scene filter IDs & settings stay intact).
   - Registers cleanly in Windows **Installed Apps** for easy uninstall (keeping OBS's plugin folder clean with only the DLL and manifest).

### Option B: Portable ZIP
1. Download **`obs-stream-audio-1.0.3-windows-x64.zip`** from [Releases](https://github.com/Marek-Codex/obs-stream-audio/releases).
2. Close OBS Studio.
3. Extract and copy the `obs-stream-audio` folder (`obs-stream-audio.dll` + `data\`) into:
   - **Standard Windows OBS:** `C:\ProgramData\obs-studio\plugins\`
   - **Portable OBS (`portable_mode` / `--portable`):** `<OBS root>\plugins\` *(portable OBS ignores `ProgramData`)*
4. If upgrading via ZIP from an older release, delete any legacy `obs-stream-audio\bin\64bit\` folder after extracting.
5. Reopen OBS Studio — all 5 filters appear individually in any audio source's **Filters → `+`** menu.

---

## Performance

Measured on `1.0 s` of `48 kHz` stereo audio in release mode (standalone statically linked DLL, zero external runtime dependencies):

| Filter | Time per `1.0 s` Audio | % of 1 Core | Added Latency |
| :--- | :---: | :---: | :---: |
| `Game Audio` | `0.66 ms` | **`0.066%`** | `3 ms` |
| `Media & Alerts` | `1.81 ms` | **`0.181%`** | `3 ms` |
| `Voice Chat` | `2.13 ms` | **`0.212%`** | `3 ms` |
| `Music Bed` | `2.23 ms` | **`0.223%`** | `3 ms` |
| `Vocal Clarity` *(DFN3 Balanced, dual-mono)* | `11.60 ms` | **`1.160%`** | `43 ms` (`3 ms` when Off) |

---

## Architecture Notes

- **Single `AudioFilterSpec` FFI shim** in `src/filters/mod.rs` registers all five filters with lock-free `AtomicU64` parameter passing and serialized `UnsafeCell` DSP state.
- **16-sample control-rate dynamics** (`3 kHz` at `48 kHz`) with exact precomputed ballistics (`BlockCoeff`) and linear per-sample gain interpolation (`apply_gain_ramp`) — zero zipper noise and minimal CPU.
- **C¹-continuous soft-clip backstop** behind every `3 ms` stereo-linked lookahead limiter (no step cliff / crackle at ceiling).
- **Zero-alloc denoiser hot path** using an inline double-buffered 480-sample array with lazy stereo & resampler allocation.
- Exact runtime `obs.dll` bindings targeting **OBS Studio 33.0.3** (`src/obs_ffi.rs`), verified with ABI layout tests.

---

## Building & Packaging from Source

Requires Rust (`stable-x86_64-pc-windows-gnu`) and MinGW-w64 (`dlltool`, `as`). Packaging the `.exe` installer also uses [Inno Setup 6](https://jrsoftware.org/isinfo.php) (`winget install --id JRSoftware.InnoSetup --exact --source winget --scope user`).

```powershell
# Run lints and full test suite
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test --release

# Run CPU benchmarks
cargo test --release bench_realtime_factor -- --ignored --nocapture

# Build & install locally (close OBS first)
.\install.ps1

# Build release artifacts in dist\ (portable ZIP + Inno Setup installer + SHA256SUMS.txt)
.\package.ps1
```

---

## Stats & Star History

<div align="center">
<a href="https://star-history.com/#Marek-Codex/obs-stream-audio&Date">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/svg?repos=Marek-Codex/obs-stream-audio&type=Date&theme=dark" />
    <source media="(prefers-color-scheme: light)" srcset="https://api.star-history.com/svg?repos=Marek-Codex/obs-stream-audio&type=Date" />
    <img alt="OBS Stream Audio Suite Star History Chart" src="https://api.star-history.com/svg?repos=Marek-Codex/obs-stream-audio&type=Date" width="600" />
  </picture>
</a>

<br />

![Last Commit](https://img.shields.io/github/last-commit/Marek-Codex/obs-stream-audio?style=flat-square&color=3CA0FF&label=Last%20Commit)
![Repo Size](https://img.shields.io/github/repo-size/Marek-Codex/obs-stream-audio?style=flat-square&color=A03CFF&label=Repo%20Size)
![Commit Activity](https://img.shields.io/github/commit-activity/m/Marek-Codex/obs-stream-audio?style=flat-square&color=4ED6A7&label=Commits%2Fmo)

</div>

> The README badges and anime counter are external images served by Shields.io and Moe Counter; the counter tracks image loads, not unique installs.

---

## Community & Support

Built by **MarekCodex** under **Plexus Forge** for the **Codex Plexus** community (*Guardians of Codex*).

- **Twitch:** [twitch.tv/marekcodex](https://twitch.tv/marekcodex)
- **Hub:** [marekcodex.tv](https://marekcodex.tv)
- **Ko-fi:** [ko-fi.com/marekcodex](https://ko-fi.com/marekcodex)

Licensed under the [MIT License](LICENSE).
