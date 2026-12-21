# README Update Report

**Date:** 2026-12-21  
**Files Modified:**
- `README.md`
- `docs/README_UPDATE_REPORT.md`

---

## 1. Sources Inspected

- `Cargo.toml` (workspace members, edition, license, exact dependency versions)
- `LICENSE` (verified `GNU General Public License v3.0`)
- `crates/audio-engine/Cargo.toml` (`symphonia 0.6.1`, `symphonia-opus 0.1.3`)
- `crates/integrations/src/lib.rs` (Discord RPC, Last.fm, ListenBrainz, Listen Together, SMTC)
- `crates/lyrics/src/lib.rs` (LRCLIB, YouTube Music, Lyrics.ovh, local `.lrc`, disk cache)
- `scripts/installer.iss` (Inno Setup packaging script for `target\release\bitchord.exe`)
- `docs/` directory listing and prior stage reports

---

## 2. Sections Created / Updated in `README.md`

1. **Project Identity & Independence Notice** — RustChord tagline, native Rust + Slint positioning, explicit non-affiliation with BitChord.
2. **Disclaimer** — Third-party independence, no centralized media hosting, no circumvention claims, user compliance responsibility.
3. **Features** — Classified into **Implemented**, **In Progress**, and **Planned** across Desktop Experience, Music Sources, Audio Engine & DSP, Audio Output, Music Experience, and Integrations (distinguishing Discord Rich Presence from Discord Community Support).
4. **Performance & Memory Usage** — Working Set vs Private Bytes explanation, honest comparison table, and Mermaid `xychart-beta` containing only actual measurements.
5. **Architecture & Technology Stack** — Mermaid architecture diagram using all 11 real workspace crates and verified dependencies from `Cargo.toml`.
6. **Screenshots, Installation & Build from Source** — Placeholder comment (no screenshot files in repo), development status (`dist/` not present, `scripts/installer.iss` documented), and `cargo build --release -p bitchord-app`.
7. **Community & Support** — Discord (`https://discord.gg/ga72jZQFba`), Saweria (`https://saweria.co/raydenfly`), and Tako (`https://tako.id/rayextended/gift`) with donation disclosures.
8. **Credits & Acknowledgements + License** — Upstream BitChord, BitChord-Desktop-Revived visual reference, third-party crates, and `GPL-3.0-only` (`LICENSE`).

---

## 3. Benchmark Data Used & Missing Data

### Used (Observed / Provided)
- **RustChord (`0.1.0` release build, measured `2026-12-21 15:22:26 +07:00` on Windows 10/11 x64, 10s idle with authenticated YouTube Music home feed & artwork loaded):**
  - Working Set: `132.55 MB`
  - Private Bytes: `228.98 MB`
  - Threads: `27`
- **RustChord (previous minimal-idle measurement):**
  - Working Set: `75.74 MB`
  - Private Bytes: `127.24 MB`
  - Threads: `22`
- **BitChord Desktop 1.8-beta1 (user-reported observation):**
  - Working Set: `~722 MB (reported)`
  - Private Bytes: `Not measured`

### Missing (Marked `Not measured` / `Pending`)
- **YouTube Music Browser (multi-process):** Working Set & Private Bytes not measured in this environment.
- **YouTube Music Electron (multi-process):** Working Set & Private Bytes not measured in this environment.

---

## 4. Feature Classification Summary

- **Implemented:** Native Rust + Slint UI, Mini-player, Fullscreen player, Queue & Autoplay, Local library scanner, BitChord HTTP Addons, YouTube Music Innertube (`WEB_REMIX`), On-demand WebView2 Google sign-in + DPAPI, `ProxyRouter`, Symphonia + Opus decoding, Progressive HTTP Range streaming, 10-band Graphic/Parametric EQ, Loudness/Limiter/Crossfade, CPAL Shared, Windows WASAPI Exclusive, Multi-provider Lyrics, High-Res Artwork pipeline, SQLite storage, SMTC, Discord Rich Presence, Last.fm & ListenBrainz.
- **In Progress:** YouTube Music PoToken/BotGuard & SABR transport, Closed third-party Addon attestation compatibility, Listen Together.
- **Planned:** FFmpeg/librempeg secondary decoder fallback, Physical DAC/loopback Bit-Perfect hardware verification.

---

## 5. Remaining Documentation Gaps

- No committed screenshot PNGs currently exist in the repository (`docs/screenshots/` placeholder comment added in `README.md`).
- Controlled same-session multi-process memory benchmarks for YouTube Music Browser and YouTube Music Electron remain pending.
