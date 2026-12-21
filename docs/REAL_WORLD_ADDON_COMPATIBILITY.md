# Real-World BitChord Addon Compatibility Audit

> **Audit Date:** `2026-12-20` | Read-only verification against public Addon endpoints.  
> **Scope:** `manifest.json` and read-only `/search` challenge verification. No stream downloads, brute-forcing, or private path enumeration were performed.

---

## 1. Audited Targets

### Target 1: jepa Addons (`my.jepa.addons`, v`1.9.23`)
- **Public Manifest (`GET /manifest.json`):** HTTP `200 OK`
  - **Fields observed:** `id`, `name`, `version`, `description`, `resources` (`["search", "stream"]`), `bitchordAuth: true`, `checkValidLossless: 1`, `allowDownloads: 1`, `settings`:
    - `quality` (`type: "select"`, `default: "lossless"`, options: `lossless`, `high`, `low`)
    - `atmos` (`type: "select"`, `default: "stereo"`, options: `stereo`, `auto`)
- **Search (`GET /search?q=Let+Down&quality=lossless`):** HTTP `200 OK`
  - **Fields observed on track:** `id` (`"dz:138539979"`), `title`, `artist`, `album`, `duration` (`299`), `artworkURL`, `format` (`"flac"`), `audioQuality` (`"LOSSLESS"`), `source` (`"Deezer"`).

### Target 2: juanjob hi res (`dev.akira.bitchord-hires`, v`1.2.3`)
- **Public Manifest (`GET /manifest.json`):** HTTP `200 OK`
  - **Fields observed:** `id`, `name`, `version`, `description`, `resources` (`["search", "stream"]`), `bitchordAuth: true`, `checkValidLossless: 1`, `allowDownloads: 1`, `settings` (`quality`: `lossless`/`high`/`low`, `atmos`: `stereo`/`auto`).
- **Search (`GET /search?q=Let+Down&quality=lossless`):** HTTP `401 Unauthorized`
  - `WWW-Authenticate: BitChord realm="bitchord-addons", error="missing", error_description="This addon only works in the official BitChord app"`
  - JSON body: `{"error":"bitchord_auth","code":"missing","message":"This addon only works in the official BitChord app"}`.

### Target 3: Confih Hi-Res (`app.bitchord.confih`, v`2.6.1`)
- **Public Manifest (`GET /manifest.json`):** HTTP `200 OK`
  - **Fields observed:** `id`, `name`, `version`, `resources` (`["search", "stream"]`), `allowDownloads: 1`, `checkValidLossless: 1`, `bitchordAuth: true`, `settings`:
    - `quality` (`type: "select"`, `label: "Audio quality"`, `default: "max"`, options: `max`, `lossless`, `high`, `low`).
- **Search (`GET /search?q=Let+Down&quality=lossless`):** HTTP `401 Unauthorized` with the same `WWW-Authenticate: BitChord ... error="missing"` challenge.
- **Private Installation URL Note:** Confih's public website states that its complete installation URL uses an operator-provided private path. No path guessing or enumeration was attempted.

---

## 2. Compatibility Gaps Identified & Fixed

1. **Preserving Manifest, Setting, Track, and Stream Metadata (`crates/streaming/src/addon/models.rs`):**
   - **Gap:** `AddonManifest` previously did not store `description`, `icon`, `types`, `contentType`, or unknown top-level fields; `AddonSetting` did not store `type`, `label`, or `help`; `AddonTrack` did not store `provider`/`source` (e.g. `"Deezer"` on jepa) or `isrc`; `AddonStream` did not store `provider`, `expiresAt`, or unknown fields.
   - **Fix:** Added these typed optional fields plus `extra: serde_json::Map<String, Value>` on `AddonManifest`, `AddonTrack`, and `AddonStream` so unknown metadata is never silently discarded.
2. **Atmos, Lossless & Non-Fabrication Invariants:**
   - Verified `extract_audio_meta` classifies `audioMode: "DOLBY_ATMOS"` as `AudioCodec::Eac3Joc` (`is_atmos = true`) and never classifies it as stereo.
   - Verified `extract_audio_meta` determines lossless status from the resolved stream's actual codec/metadata, never from the requested `quality` query param, and never fabricates `bit_depth`, `sample_rate_hz`, or `bitrate_kbps`.

---

## 3. Features Verified vs. Unverified

- **Verified (via live read-only checks + offline fixtures):**
  - `manifest.json` parsing across all 3 real-world addons (`id`, `name`, `version`, `description`, `resources`, `bitchordAuth`, `checkValidLossless`, `allowDownloads`, `settings` with `select`/`label`/`default`/`options`).
  - `jepa` search response parsing (`source: "Deezer"`, `duration`, `artworkURL`, `format`, `audioQuality`).
  - `juanjob` and `confih` `401 WWW-Authenticate: BitChord` authentication enforcement.
- **Unverified (requires live `ADDON_AUTH_URL` attestation / private operator URLs):**
  - Live `/v1/attest-desktop` token issuance against production `ADDON_AUTH_URL`.
  - Live `/stream/{id}` responses from `jepa`, `juanjob`, and Confih's private installation URL.

---

## 4. Tests Added

- [crates/streaming/tests/real_world_addon_fixtures.rs](file:///d:/bitcord-rs/crates/streaming/tests/real_world_addon_fixtures.rs) (100% deterministic offline tests using saved public manifest fixtures in `crates/streaming/tests/fixtures/`):
  - `real_world_manifests_preserve_all_metadata_and_settings`
  - `atmos_is_never_classified_as_stereo_and_missing_meta_is_not_fabricated`
  - `real_world_401_challenge_and_jepa_search_shape`
