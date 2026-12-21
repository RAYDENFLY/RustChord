# Stage 7 — Production Hardening, Security, Performance & Release

## 1. Hardening & Crash Recovery
- Atomic `settings.toml` persistence with backup on corruption (`crates/settings`).
- SQLite WAL mode + transactional playlist/session writes (`playback_session` saved on close in `crates/app`).
- Bounded rotated log file (`%APPDATA%\BitChord\logs\bitchord.log`, 2 MiB rotation) with `redact_secrets` (`crates/app/src/diagnostics.rs`).
- HTTPS-only GitHub Releases update checker with SHA-256 verification and explicit user confirmation (`crates/app/src/updater.rs`).

## 2. Security Audit Summary
- **No plaintext secrets**: `AddonAuth` uses Windows DPAPI (`CryptProtectData`); `ProxyConfig`, `LastFmConfig`, and `ListenBrainzConfig` redact secrets in `Debug`; `diagnostics::redact_secrets` scrubs tokens/cookies/passwords/query secrets.
- **Transport**: `AddonAuth::is_loopback_or_https` blocks sending auth headers over plain non-loopback HTTP; `AddonClient` validates URLs and caps redirect hops (`MAX_REDIRECTS = 3`) and cache entries (`MAX_CACHE_ENTRIES = 128`).
- **Unsafe code**: Restricted to `wasapi_exclusive.rs` (Windows COM/WASAPI FFI) and `auth.rs` (Windows DPAPI FFI), each wrapped in RAII guards.

## 3. Windows Installer (`scripts/installer.iss`)
- Inno Setup script targeting Windows 10/11 x64 (`MinVersion=10.0`, `ArchitecturesAllowed=x64compatible`), installing `target/release/bitchord.exe`, `LICENSE` (GPL-3.0), and `README.md` without bundling Chromium/Electron.
- Note: Inno Setup (`iscc.exe`) compilation and clean-VM install/uninstall test are marked **NOT TESTED** if `iscc.exe` is not installed in the build environment.
