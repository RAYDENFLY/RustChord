# BitChord Addon Protocol Specification (Code-Verified)

> **Source of Truth:** Extracted verbatim from `upstream/BitChord` (`app/.../data/sources/addon/*`, `AddonSource.kt`, `SourceRegistry.kt`, `SourceResolver.kt`) and `upstream/BitChord-PC` (`app/src/addons/*`, `desktop/src/addons.ts`, `fixtures/addon/*`).  
> **Compatibility Rule:** Existing BitChord Addon servers must work unmodified against the Rust client. No endpoint paths, query parameters, or JSON fields may be invented or altered.

---

## 1. Base URL Normalization & Share Blobs

### 1.1 Base URL Normalization
Given a user-supplied URL `raw`:
1. Decode share blobs if applicable (`AddonUrlCodec.decode` on Android):
   - Plain JSON `{"url":"..."}` or `{"baseUrl":"..."}`
   - Deep link `bitchord*://...#<blob>` or `?c=<blob>`
   - Raw `base64` / `base64url` (length >= 8) decoding to JSON (`url`/`baseUrl`) or a direct `http://`/`https://` URL.
2. Trim whitespace and trailing `/`.
3. If the last path segment (before `?`) ends with `.json` (case-insensitive), strip that `.json` filename and trailing `/`.
   - `BitChord-PC` preserves any query string (`${protocol}//${host}${path}${search}`).

### 1.2 Discovery Order
1. If the pasted URL ends with `.json` (not `manifest.json`), Android tries `[url, "{base}/manifest.json"]`; `BitChord-PC` tries `["{base}/manifest.json", "{base}/{pasted}"]`.
2. Otherwise, try `GET {base}/manifest.json`.
3. **Fallback Probe:** If manifest discovery fails, probe `GET {base}/search?q=music`. If it returns HTTP `2xx` with valid search JSON (even 0 tracks), synthesize a manifest:
   - `id = base`
   - `name = host` (Android) or `""` (PC)
   - `resources = ["search", "stream"]`
   - `bitchordAuth = false`

---

## 2. The Three JSON Endpoints (All HTTP `GET`)

### 2.1 `GET {base}/manifest.json`
Lenient JSON parsing (unknown keys ignored; malformed scalars degrade to defaults).

```json
{
  "id": "string (required non-blank for manifest validation)",
  "name": "string (default \"\")",
  "version": "string (default \"\")",
  "resources": ["search", "stream"],
  "settings": [
    {
      "key": "quality",
      "default": "LOSSLESS",
      "options": [
        { "value": "LOSSLESS", "label": "Lossless" },
        { "value": "HIGH", "label": "High" }
      ]
    }
  ],
  "allowDownloads": true,
  "checkValidLossless": false,
  "bitchordAuth": false
}
```

- **Flag parsing (`asFlag`):** Accepts `bool`, `number` (`!= 0`), or `string` (`"1"|"true"|"yes"|"on"` → `true`; `"0"|"false"|"no"|"off"` → `false`; numeric string `!= 0` → `true`).
  - `allowDownloads` defaults to `true`.
  - `checkValidLossless` defaults to `false` (Android-only lossless output gate).
  - `bitchordAuth` defaults to `false`.
- **Scalar query values (`asQueryValue`):** Accepts `string | number | boolean | null`; numbers/booleans preserve literal representation (e.g. `320` → `"320"`); blank strings, `null`, arrays, and objects become `null`.
- **Quality picker:** Only a setting with `key == "quality"` and `>= 2` distinct usable options is exposed in UI quality selection.
- **Playability:** Playable if `resources` is empty OR contains `"search"` (case-insensitive).

### 2.2 `GET {base}/search`
**Query Parameters:**
- `q`: trimmed search query (required; empty query returns `[]` without network call)
- `title`: trimmed target title (omitted if empty)
- `artist`: trimmed target artist (omitted if empty)
- Settings params from `settingsFor(...)` (see §2.4)
- *Note:* No `limit` parameter is sent on the wire; the client slices results locally (e.g., `MATCH_CANDIDATES = 15`).

**Response (`AddonSearchResponse`):**
```json
{
  "tracks": [
    {
      "id": "string (required non-blank)",
      "title": "string (required non-blank)",
      "artist": "string (default \"\")",
      "album": "string (default \"\")",
      "duration": 245.0,
      "artworkURL": "string | null",
      "albumArtworkURL": "string | null",
      "format": "flac",
      "audioQuality": "LOSSLESS",
      "audioMode": "STEREO | DOLBY_ATMOS | SONY_360RA | null",
      "audioModes": ["string"],
      "atmos": false,
      "streamURL": "string | null"
    }
  ]
}
```
- Rows with blank `id` or `title` are discarded.
- `duration` (seconds) is read as `f64` and truncated to integer seconds if `> 0`.
- `artworkURL` falls back to `albumArtworkURL` if null/blank.
- **Important:** Even when `streamURL` is present on `AddonTrack`, both Android and PC **still call `GET /stream/{id}` first** to obtain authoritative transport/codec metadata, falling back to `track.streamURL` only if `/stream/{id}` fails or returns an empty `url`.

### 2.3 `GET {base}/stream/{trackId}`
- `trackId` is encoded as a single URL path segment (percent-encoding `/` and `?`).
- **Query Parameters:** Settings params from `settingsFor(...)` (§2.4).

**Response (`AddonStream`):**
```json
{
  "url": "string (empty/missing = miss, triggers fallback to track.streamURL)",
  "format": "flac",
  "quality": "string",
  "streamQuality": "string",
  "audioQuality": "string",
  "codec": "string | null",
  "fileCodec": "string | null",
  "container": "string | null",
  "containerFormat": "string | null",
  "manifest": "none | hls | dash | null",
  "mediaType": "string | null",
  "mimeType": "string | null",
  "encrypted": false,
  "sampleRate": 44100,
  "bitDepth": 16,
  "bitrate": 900,
  "audioMode": "string | null",
  "audioModes": ["string"],
  "error": "string | null"
}
```
- **Encryption gate:** `encrypted` values `false`, `"false"`, `"none"`, `null`, or blank → `isEncrypted = false`. Any other truthy/non-blank value → `isEncrypted = true` and the stream is **refused**.
- **Expiration:** Although `fixtures/addon/stream-let-down.json` includes `expiresAt`, neither Android nor PC reads `expiresAt`; both cache stream responses for a fixed `STREAM_TTL_MS = 5 * 60_000` (5 minutes).

### 2.4 `settingsFor` Query Parameter Construction
1. Seed `params[setting.key] = defaultValue` for every declared `manifest.settings` entry with non-blank `key` and non-null `default`.
2. Set `quality`:
   - `LOSSLESS` (or PC default): `pickedQuality` (if valid in `options`, or if `!manifest`), else `options[0]`, else `"LOSSLESS"`.
   - `HIGH` / `LOW` (Android tier matching): case-insensitive exact match, else substring match against `HIGH_WORDS = ["high", "320", "normal", "standard"]` or `LOW_WORDS = ["low", "96", "128", "min"]`, else `options[0]`, else `tier`.
3. Set `atmos`:
   - If `stereoOnly == true`: remove `atmos` if undeclared; if declared, pick first option matching `/^(0|false|off|no|none|never|stereo)$/i`, else `"0"`.
   - If `stereoOnly == false`: Android adds `atmos=auto` if `DeviceCodecs.atmosWanted` and not already set; Desktop omits `atmos=auto`.

---

## 3. Audio Metadata & Transport Extraction Rules

- **Transport (`transport`):** Checked in order `manifest` → `mediaType` → `format` (non-blank):
  - `"hls"`, `"m3u8"`, `"application/x-mpegurl"`, `"application/vnd.apple.mpegurl"` → `"hls"`
  - `"dash"`, `"mpd"`, `"application/dash+xml"` → `"dash"`
  - Anything else (including `"none"`) → progressive stream (`null`).
- **Codec (`formatOf`)** priority order (first match in `AUDIO_CODECS = {"flac", "alac", "wav", "aiff", "mp3", "aac", "he-aac", "m4a", "mp4", "ogg", "opus", "vorbis", "webm", "eac3-joc", "ec3-joc"}`):
  1. `statedCodec` (`codec` ?? `fileCodec`)
  2. `statedContainer` (`container` ?? `containerFormat`) **only if** in `SELF_DESCRIBING_CONTAINERS = {"flac", "wav", "mp3", "aiff"}`
  3. `mimeType` subtype (after `/`, before `;`, trimmed & lowercased)
  4. `isDolbyAtmos` (`ATMOS_HINT` on `qualityText + audioMode + audioModes + statedCodec`) → `"eac3-joc"`
  5. `qualityTier(qualityText) == "LOSSLESS"` → `"flac"`
  6. URL path extension (before `?`, after last `.`)
- **Numeric normalization:**
  - `sampleRate`: if `< 1000`, multiply by `1000` (kHz → Hz); else regex `/([\d.]+)\s*kHz/i * 1000`.
  - `bitDepth`: `bitDepth` field, else regex `/(\d{1,2})\s*-?\s*bit/i` clamped to `8..32`.
  - `bitrate`: if `> 3000`, divide by `1000` (bps → kbps); else regex `/(\d{2,4})\s*kbps/i`.
- **URL validation (`malformed`):** Must parse as `http://` or `https://` and must not contain a doubled origin (`url.indexOf(origin, origin.length) >= 0`).
- **Audio Media Fetch:** Stream URLs are fetched with `User-Agent: BitChord/v{version} (desktop; windows)`, forwarding `Range`, `If-Range`, `Accept`, and **omitting `Origin` and `Cookie`** to prevent CDN 403 rejections.

---

## 4. Authentication (`AddonAuth` & Desktop Attestation)

- **Activation:** Auth headers are sent only if `manifest.bitchordAuth == true` OR the addon returns `HTTP 401` with `WWW-Authenticate: BitChord...`.
- **Transport Security:** Never send auth headers over `http://` unless loopback (`localhost`, `127.0.0.1`, `::1`). Strip auth headers on cross-origin `3xx` redirects (`MAX_REDIRECTS = 3`).
- **Headers:**
  - `X-BitChord-Token: <token>`
  - `X-BitChord-Proof: v1.<timestampMs>.<base64url(r || s)>`
    - `timestampMs = nowMs + clockOffsetMs` (synced from `/v1/challenge` `serverTime`).
    - Signed payload: `"bitchord-addon-proof/v1\n<normalizedHost>\n<timestampMs>\n<tokenHash>"` where `tokenHash = base64url_nopad(SHA-256(token))`, `normalizedHost` is lowercased without port/brackets/trailing dot.
    - Signature: ECDSA P-256 (`SHA256withECDSA`) raw 64-byte IEEE P1363 `r || s`, unpadded `base64url`.
    - Proof reused per `host|tokenHash` for `30_000 ms`; token refreshed `5 * 60_000 ms` before `expiresAt`.
- **Desktop Attestation (`ADDON_AUTH_URL`, 20s timeout):**
  1. `GET /v1/challenge` → `{"challenge": "<b64url>", "serverTime": <ms>}`
  2. `POST /v1/attest-desktop` → `{"challenge": "...", "publicKey": {kty, crv, x, y}, "signature": "<b64url(sign('bitchord-desktop-attest/v1\n' + challenge))>", "platform": "win32", "version": "<appVersion>"}`
  3. Response: `{"token": "...", "expiresAt": <ms>, "serverTime": <ms>?}`.
- **401 Retry Rules:** Max `2` auth retries; `"expired"` / `"invalid_token"` forces fresh attestation; other errors (`"stale_proof"`, `"unavailable"`) fail immediately.

---

## 5. HTTP Transport, Caching & Multi-Addon Isolation

- **Headers:** `Accept: application/json`, `User-Agent: BitChord/v{version} (desktop; windows)`.
- **Timeouts:** `45s` request timeout, `60s` read timeout.
- **Status Codes:**
  - `404` → `AddonNotFound` (treated as track miss on `/search` or `/stream`, NOT a source fault; fatal on `/manifest.json`).
  - `429` → Per-client rate-limit gate (`quietUntil`), max `2` retries, `Retry-After` seconds or exponential backoff `500ms << attempt` clamped to `[500ms, 8000ms]`.
  - `5xx` → `AddonUnavailable` (transient; source stays active).
  - Other `4xx` → `AddonRejected` (permanent/config fault).
- **In-flight Deduplication (`SharedCalls`):** Concurrent identical calls share one task; failures are **not** cached. TTLs: Manifest `10 min`, Search `10 min`, Stream `5 min`.
- **Multi-Addon Storage, Ordering & Isolation:**
  - Stored in user-configured priority order (`SourceKind::Addon` rank `0`).
  - Deduplicated by URL canonicalization (lowercased scheme+host, case-sensitive path+query preserved, trailing `/` and `.json` stripped).
  - Direct search queries all active addons concurrently; per-addon failures are isolated and logged without blocking sibling addons.
  - Playback resolution (`bestAcross` / `addonStreamFor`) races/evaluates eligible addons concurrently, returning the highest-ranked acceptable stream and queuing tracks under `src:{configId}::{trackId}`.
