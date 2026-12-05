<div align="center">

<img src="assets/icon.png" width="112" height="112" alt="Nhịp icon" />

# Nhịp

**A fast, lightweight native desktop music player written in Rust (`egui`/`eframe`) with a zero-UI audio core, word-synced lyrics, and GPU bokeh visuals.**

[![Release](https://img.shields.io/github/v/release/cecon123/nhip?style=flat-square&color=1ed760&label=release)](https://github.com/cecon123/nhip/releases/latest)
[![CI](https://img.shields.io/github/actions/workflow/status/cecon123/nhip/ci.yml?branch=main&style=flat-square&label=CI)](https://github.com/cecon123/nhip/actions/workflows/ci.yml)
[![Rust](https://img.shields.io/badge/Rust-2021-orange?style=flat-square&logo=rust)](https://www.rust-lang.org/)
[![Platform](https://img.shields.io/badge/platform-Windows%20%7C%20Linux%20%7C%20macOS-242424?style=flat-square)](#build-from-source)

[Features](#features) · [Screenshots](#screenshots) · [Download](#download) · [Build from Source](#build-from-source) · [Architecture](#architecture) · [Contributing](#contributing)

<br />

<img src="assets/screenshots/home.png" alt="Nhịp Home — Indie & Rap Việt (Ngọt, Low G, Thắng)" width="100%" />

</div>

---

## Screenshots

All screenshots below are captured directly from the live Nhịp desktop app streaming real tracks, artwork, artist profiles, and word-synced lyrics (*Ngọt*, *Low G*, *Thắng*).

<table>
  <tr>
    <td width="50%" align="center">
      <img src="assets/screenshots/lyrics.png" alt="Word-Synced Lyrics with GPU Bokeh & Gaussian Glow" width="100%" /><br />
      <sub><b>Word-Synced Lyrics</b> — Syllable-level illumination, 2-pass GPU Gaussian depth blur, and Kawarp bokeh</sub>
    </td>
    <td width="50%" align="center">
      <img src="assets/screenshots/cinema.png" alt="Fullscreen Cinema Lyrics Mode" width="100%" /><br />
      <sub><b>Cinema Mode</b> — Immersive album art, glass capsule timeline, and live synced lyrics</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="assets/screenshots/artist.png" alt="Live Artist Page — Ngọt" width="100%" /><br />
      <sub><b>Live Artist Pages</b> — Full-bleed banners, verified badges, listener counts, popular tracks & discography</sub>
    </td>
    <td width="50%" align="center">
      <img src="assets/screenshots/search.png" alt="Live YouTube Music Search — Low G" width="100%" /><br />
      <sub><b>Instant Search</b> — Unified search with Top Result cards, quick save, and live Now Playing preview</sub>
    </td>
  </tr>
</table>

---

## Features

### Audio Engine & DSP (`crates/nhip-core`)
- **Gapless, Crossfade & AutoMix:** Seamless album hand-overs, configurable crossfade (`0–12 s`), and beat-matched AutoMix transitions (`timestretch`).
- **Studio-Grade Processing:** 6-band biquad equalizer (`±12 dB`, `0.1 dB` step, 22 presets + interactive curve), `-14 dB` loudness normalization (Quiet / Normal / Loud), lookahead peak limiter, and cubic Hermite resampling.
- **Fast, Non-Blocking Streaming:** Background deck loader, multi-worker HTTP range read-ahead (`symphonia` + `cpal`), stream URL TTL caching, and `0 Hz` idle audio worker parking when paused.
- **Deterministic Testing:** Pure Rust backend with zero UI dependencies and headless `Engine::start_silent` / `Output::timer` execution.

### Music Library & YouTube Music
- **Unified Playback:** Play local audio files (embedded metadata & artwork via `lofty`) alongside live YouTube Music Home, Search, Artist, Album, and Playlist views.
- **Smart Autoplay & Taste Ranking:** Proactive radio queue prefetching ranked by local privacy-preserving play/skip counts, likes, and followed artists (`TasteIndex`).
- **Library Organization:** Custom playlists, playlist folders, pinning, custom cover images, instant filtering, and atomic crash-safe persistence (`user.json` + rolling `.bak`).

### Synced Lyrics & GPU Visuals
- **Progressive Multi-Provider Lyrics:** Races LyricsPlus v2 mirrors, LRCLIB, and YouTube Music progressively with local disk caching and full `.ttml` import/export manager.
- **Expressive Typography & Motion:** Word/syllable sweep illumination, duet vocalist alignment, background vocal sub-lines, animated 3-dot instrumental interludes, smooth exponential auto-scroll, and a morphing hover pill.
- **OpenGL (`glow`) Shaders:** Domain-warped Kawarp bokeh backdrops (`src/ui/backdrop/`), frosted `GlassCard` surfaces, 2-pass separable Gaussian blur/glow (`lyrics_gpu`), and `prefers_reduced_motion` support.
- **Flexible Viewing Modes:** Inline Lyrics page, Right-Panel GlassCard, Cinema mode, OS Fullscreen (`F11`), and an always-on-top draggable Popup Lyrics window.

### Native Desktop Ergonomics
- **Responsive 3-Pane Chrome:** Frameless custom window controls, collapsible/resizable sidebars, desktop (`1304×724`) and compact (`800×600`) breakpoints, and `0 Hz` idle repaint sleeping when paused.
- **Platform Integration:** Windows SMTC media controls (`souvlaki`) & Mica/Acrylic backdrop styles; cross-platform CJK/Vietnamese/symbol font fallback on Windows, Linux, and macOS.
- **Bilingual & Keyboard-First:** Complete Vietnamese and English UI localization plus full desktop keyboard shortcuts with text-input focus guards.

---

## Download

Prebuilt Windows x64 portable binaries (with `SHA256SUMS.txt` verification) are published automatically on [**GitHub Releases**](https://github.com/cecon123/nhip/releases/latest):

1. Download `Nhip-v*-windows-x64.zip` from the latest release.
2. Extract anywhere and launch `nhip.exe` (portable mode is enabled via `nhip.portable`, storing library data and settings in the extracted folder).

---

## Build from Source

### Prerequisites
- **Rust** stable toolchain (2021 edition) via [rustup](https://rustup.rs/).
- **Linux system libraries** (Debian/Ubuntu):
  ```bash
  sudo apt-get install -y libasound2-dev libgtk-3-dev libxcb-render0-dev \
    libxcb-shape0-dev libxcb-xfixes0-dev libxkbcommon-dev libssl-dev pkg-config
  ```
- **Windows:** MSVC toolchain (`.cargo/config.toml` automatically enables bundled `rust-lld.exe` for fast linking).

### Run & Build
```bash
# Run in development mode
cargo run --locked

# Build optimized release binary
cargo build --locked --release
```

On Windows, package a portable release archive with:
```powershell
.\package-windows.ps1
```

---

## Architecture

```text
.
├── crates/nhip-core/       # Pure Rust backend (strictly zero UI dependencies)
│   └── src/
│       ├── audio/          # Mixer, biquad EQ, limiter, AutoMix, HTTP range reader, resampling
│       ├── library.rs      # Tracks, playlists, folders, TasteIndex, atomic user.json persistence
│       ├── queue.rs        # Context/user queue priority, shuffle/unshuffle, repeat, preload skip
│       ├── ytm.rs          # Direct InnerTube YouTube Music client, LRU caches, lyrics racing
│       ├── lrclib.rs       # LyricsPlus v2 & LRCLIB progressive fetchers/parsers
│       ├── lrc.rs          # Unified line/word lyric model, LRC parser, adaptive interlude timeline
│       ├── ttml.rs         # Media-time & Apple/AMLL TTML parser
│       ├── spicy.rs        # Optional Spicy Lyrics API client
│       └── mechanics.rs    # Normalization, limiter, transition, and EQ math
├── src/                    # Native desktop UI binary (`nhip`, egui/eframe + glow)
│   ├── main.rs             # Entry point, CLI flags, procedural Liquid Glass icon renderer
│   ├── app.rs              # Application state, Action reducer, shortcuts, coalescing persist worker
│   ├── art.rs              # Bounded LRU ArtCache, lazy backdrop blur, letterbox cropping
│   ├── media.rs            # Windows SMTC media key bridge
│   ├── theme.rs            # Design tokens, typography, embedded & cross-platform fallback fonts
│   └── ui/                 # Top bar, sidebar, local & YTM views, player bar, lyrics, GLSL shaders
├── assets/
│   ├── icon.png            # 512×512 rendered app icon
│   ├── fonts/              # Embedded UI & lyrics fonts
│   └── screenshots/        # Live app screenshots
├── tests/
│   ├── repo_invariants.rs  # Automated architecture, Cargo, popup, headless-egui & GLSL checks
│   └── ui-baselines/       # Offline reference captures for regression diffing
└── .github/workflows/      # Cross-platform CI (`ci.yml`) & Windows Release (`release.yml`)
```

---

## Testing & Verification

```bash
# Full workspace unit, integration, and repository invariant suite (warnings denied)
RUSTFLAGS="-D warnings" cargo test --workspace --locked

# Capture a deterministic offline UI screenshot at any viewport size
cargo run --locked -- --size 1304x724 --page lyrics --screenshot out.png
```

On Windows, run the automated 3-layer visual regression script:
```powershell
.\scripts\ux-ui-test.ps1          # Full 9-screen suite (1304×724 & 800×600)
.\scripts\ux-ui-test.ps1 -Quick   # Fast 3-screen smoke test
```

---

## Contributing

Contributions are welcome — cross-platform polish (Linux MPRIS / macOS Now Playing), audio/DSP improvements, lyrics parser edge cases, and UI refinements. See [CONTRIBUTING.md](CONTRIBUTING.md) for guidelines and PR expectations.

### Acknowledgments & Notice
- GPU bokeh shaders in `src/ui/backdrop/` are ported from [`@kawarp/core`](src/ui/backdrop/SOURCE.md) (MIT License).
- Nhịp is an independent open-source music player not affiliated with Spotify, YouTube, or Apple Music. Public metadata and synced lyrics are queried without bypassing authentication or DRM controls.
