# Addon Authentication Compatibility Report (Stage 4.1)

## 1. Live Validation Results

| Addon | Manifest | Search | Stream | Status |
| --- | --- | --- | --- | --- |
| **jepa** (`https://bitchord.jepa.my.id/k/skStKaKHKPm5EAgzTEUNqBr`) | HTTP `200` (809 B) | HTTP `200` (12,099 B) | HTTP `200` (731 B for `dz:138539979`) | **Tested successfully** |
| **juanjob** (`https://bitchord-hires-addon.de.deplexo.com`) | HTTP `200` (688 B) | HTTP `401` (`WWW-Authenticate: BitChord realm="bitchord-addons", error="missing"`) | Blocked behind `401` | **Authentication blocked** |
| **confih** (`https://bitchord.confih.tech`) | HTTP `200` (519 B) | HTTP `401` (`WWW-Authenticate: BitChord realm="bitchord-addons", error="missing"`) | Blocked behind `401` (plus private operator URL) | **Authentication blocked** |

## 2. Root Cause of `401` on `juanjob` and `confih`

1. Both servers enforce BitChord Addon Auth v1 (`X-BitChord-Token` + `X-BitChord-Proof`) on `/search` and `/stream`.
2. In the official Android (`upstream/BitChord/.../AddonAuth.kt`) and Desktop (`upstream/BitChord-PC/desktop/src/addons.ts`) codebases, `ADDON_AUTH_URL` is injected at official release build time and is **not present** in either open-source repository.
3. Without access to the official BitChord verification service URL (or Android Play Integrity / AndroidKeyStore hardware attestation for Android-only servers), an open-source desktop build cannot obtain a production `X-BitChord-Token` from the official auth service.
4. `bitchord-rs` implements the complete upstream desktop protocol (`GET /v1/challenge`, `POST /v1/attest-desktop`, ECDSA P-256 IEEE-P1363 `X-BitChord-Proof`, 64-entry proof cache cap, Windows DPAPI persistence at `%APPDATA%\BitChord\addon_auth.dpapi`, and `BITCHORD_ADDON_AUTH_URL` wiring in `SourceManager`) and passes all 8 mock-server handshake tests in `addon_integration.rs` without bypassing or spoofing authentication.
