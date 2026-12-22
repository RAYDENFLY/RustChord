# Changelog

All notable changes to **RustCord** will be documented in this file.

## [0.1.0] - 2026-12-22

### Added
- **Native Rust + Slint 1.19 Desktop UI:** Frameless macOS-style 36px custom title bar (`no-frame: true`), traffic-light window controls, Win32 native drag/resize/Aero Snap, Windows 11 rounded corners, and `#000000 → #4C0909` liquid glass theme.
- **BitChord-Inspired Home & Navigation:** `Terputar terakhir` responsive 4×4 grid, `150px` horizontal shelves with draggable sliders, shared equal-width `SegmentedTabBar`, dedicated Search page with persistent SQLite history, and Mini-Player window.
- **Audio Engine & Output:** `Symphonia 0.6.1` + `symphonia-opus` decoding (FLAC up to 24-bit/192 kHz, WAV, MP3, AAC/M4A, Ogg Vorbis, WebM/Opus), 10-band Graphic/Parametric EQ, AutoEQ import, CPAL Shared, and Windows WASAPI Exclusive mode.
- **Sources & Integrations:** BitChord 3-endpoint JSON Addon client, YouTube Music Innertube (`WEB_REMIX`), on-demand Windows WebView2 Google sign-in (DPAPI), HTTP/HTTPS/SOCKS5 `ProxyRouter`, Windows SMTC (`souvlaki`), Discord Rich Presence, and Last.fm / ListenBrainz scrobbling.
- **Multi-Provider Lyrics:** LRCLIB, YouTube Music, Lyrics.ovh, and local `.lrc` with monotonic `Instant`-backed sync, binary search + hysteresis, `16px` top/bottom padding → 50% vertical auto-centering, and `"Ikuti lirik"` follow guard.
- **Packaging:** Windows per-user Inno Setup installer (`RustCord-Setup-0.1.0.exe`), portable ZIP (`RustCord-0.1.0-portable.zip`), and SHA256 `checksums.txt`.

### Known Limitations
- **Unsigned Binaries:** `.exe` files are not digitally signed; Windows SmartScreen may display a warning — choose **"More info"** → **"Run anyway"**.
- Hardware bit-perfect output on external DACs and multi-monitor / 150% DPI setups have not been physically verified in this release.
- YouTube Music BotGuard/SABR and closed third-party Addon attestation servers remain incomplete.

### Release Notes Template
```markdown
## RustCord vX.Y.Z

### Fitur Utama
- ...

### Perbaikan
- ...

### Keterbatasan yang Diketahui
- File `.exe` belum bertanda tangan digital; jika Windows SmartScreen muncul, pilih **"More info"** lalu **"Run anyway"**.

### Cara Instal
- **Installer:** Unduh `RustCord-Setup-X.Y.Z.exe` (instalasi per-pengguna, tanpa admin).
- **Portable:** Unduh `RustCord-X.Y.Z-portable.zip`, ekstrak, lalu jalankan `rustcord.exe` (data pengguna tersimpan di `%APPDATA%\BitChord`).
```
