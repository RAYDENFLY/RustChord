# Stage 2C Upstream Audit — YouTube Player, Cipher, PoToken, Range Transport & SABR

> **Audited Sources:**
> - `upstream/BitChord`: `StreamResolver.kt`, `InnerTubeXResolver.kt`, `PlayerClient.kt`, `ChunkedDataSource.kt`, `PoTokenGenerator.kt`, `PoTokenWebView.kt`, `Downloader.kt`, `StreamLengthProbe.kt`, `ProxyRouter.kt`
> - `upstream/BitChord-PC`: `app/src/playback/youtube/resolver.ts`, `engine.ts`, `botguard.ts`, `ShakaPlayerAdapter.ts`, `innertube.ts`

---

## 1. `/player` Request Construction & Client Behavior

- **Endpoint:** `POST https://music.youtube.com/youtubei/v1/player?prettyPrint=false&hl=<hl>` (or `www.youtube.com/youtubei/v1/player` depending on client).
- **Client Order & Strategy:**
  - `BitChord-PC` anonymous: `['VISIONOS', 'YTMUSIC', 'WEB', 'MWEB']`; signed-in: `['YTMUSIC', 'WEB', 'VISIONOS']`.
  - `BitChord` Android: `VISIONOS_0_1` (version `0.1`, `osName: VISION_OS`, `RealityDevice14,1`, `platform: MOBILE`, anonymous, no PoToken) and `WEB_REMIX` (`1.20260707.12.00`, signed-in, `Origin`/`Referer` = `https://music.youtube.com`).
- **Payload:**
  ```json
  {
    "context": { "client": { "clientName": "...", "clientVersion": "...", "hl": "en", "gl": "US", "visitorData": "..." }, "request": { "useSsl": true } },
    "videoId": "<videoId>",
    "contentCheckOk": true,
    "racyCheckOk": true,
    "playbackContext": {
      "contentPlaybackContext": {
        "html5Preference": "HTML5_PREF_WANTS",
        "signatureTimestamp": 19999
      }
    },
    "serviceIntegrityDimensions": { "poToken": "<visitor_bound_pot>" }
  }
  ```
  - **Crucial Upstream Rule:** Explicitly omit `adPlaybackContext: { pyv: true }` because including it causes `googlevideo.com` to cut off streams at ~1.3 MB / ~70s.
- **Media Headers (`PlayerClient.mediaHeaders()`):**
  - Native clients (`VISIONOS`, `IOS`, `ANDROID`, `ANDROID_VR`) send `User-Agent` only (**no** `Origin` or `Referer`).
  - Browser clients (`WEB_REMIX`, `WEB`, `MWEB`) send `User-Agent` + `Origin` + `Referer`.

---

## 2. Player Response & Adaptive Formats

- `streamingData.expiresInSeconds` (and `expire=<unix_sec>` query param on stream URLs; `StreamResolver` caches direct URLs for `URL_TTL_MS = 20 min`).
- `streamingData.adaptiveFormats[]`:
  - `itag`, `url` (direct) OR `signatureCipher` / `cipher` (`s=...&sp=sig&url=...`)
  - `mimeType` (e.g. `audio/webm; codecs="opus"`, `audio/mp4; codecs="mp4a.40.2"`)
  - `bitrate`, `averageBitrate`, `audioSampleRate` (string e.g. `"48000"`), `audioChannels`, `contentLength` (string), `approxDurationMs` (string), `audioQuality` (`AUDIO_QUALITY_MEDIUM`, `AUDIO_QUALITY_HIGH`, `AUDIO_QUALITY_LOW`), `loudnessDb`
- `streamingData.serverAbrStreamingUrl` + `playerConfig.mediaCommonConfig.mediaUstreamerRequestConfig.videoPlaybackUstreamerConfig` (used when no direct audio-only format URL/cipher is present, i.e., `SABR` mode).

---

## 3. Player JavaScript Cipher (`sig` & `n` Parameter)

- `BitChord` uses `InnerTubeX` (QuickJS EJS solver + `ZemerTeam/zemer-cipher` `player_configs.json`, max 3 cached players on disk) with NewPipe/Rhino as fallback.
- `BitChord-PC` uses `youtubei.js` `Platform.shim.eval` to execute extracted `nFunction(n)` and `sigFunction(sig)` in JS.
- **Rust Feasibility:** Requires a lightweight JS runtime (evaluated in the Stage 2C toolchain spike) behind a clean `PlayerCipherSolver` trait + bounded `PlayerJsCache`, never regex-only JS evaluation.

---

## 4. BotGuard & PoToken Lifecycle

1. `POST https://www.youtube.com/api/jnn/v1/Create` (`REQUEST_KEY = "O43z0dpjhgX20SCx4KAo"`, `x-goog-api-key`, `x-user-agent: grpc-web-javascript/0.1`).
2. Execute `challenge.interpreterJavascript` in a browser/DOM VM (`PoTokenWebView` / `BotGuardClient`) → `snapshot({ webPoSignalOutput })`.
3. `POST .../api/jnn/v1/GenerateIT` → `[integrityToken, ttlSeconds]`.
4. `WebPoMinter` mints:
   - `playerRequestPoToken` bound to `visitorData` (for `WEBPO_CLIENTS`: `WEB_REMIX`/`YTMUSIC`, `WEB`, `MWEB`).
   - `streamingDataPoToken` bound to `videoId` (`?pot=...` on direct URLs or in SABR requests).
- `VISIONOS` does **not** require WebPO/PoToken.
- **Rust Feasibility:** Pure Rust cannot run Google's obfuscated BotGuard DOM VM; keep behind a `PoTokenProvider` trait + `PoTokenCache` so an isolated on-demand WebView2 helper can plug in cleanly without keeping a permanent browser alive.

---

## 5. Progressive Range Transport (`ChunkedDataSource`) & `Content-Range`

- `googlevideo.com` throttles unbounded sequential reads to ~15.5 kB/s.
- **Chunk Sizes (`PlayerClient.rangeBytesFor`):** `1 MiB` (`1024 * 1024`) for `VISIONOS`/`WEB_REMIX`/`IOS`/`ANDROID`; `512 KiB` for `ANDROID_VR`/`TVHTML5_SIMPLY*`.
- **Probe (`StreamResolver.probe`):**
  - `start = (clen > 1 MiB + 16 KiB) ? 1 MiB : 0` (`AUTH_BOUNDARY_BYTES = 1 MiB`) to test past the CDN 403 boundary.
  - Sends `Range: bytes=<start>-<end>`.
  - `403`, `404`, `410` → `Refused` (evicts URL/profile for 10 min); non-`2xx`/`416` → `Unreachable`; requires `Content-Type: audio/*` and `16 KiB` readable within `6s`.
- **HTTP Statuses:**
  - `206 Partial Content`: parse `Content-Range: bytes start-end/total` (or `bytes */total`).
  - `200 OK`: fallback when server ignores `Range` and returns full `Content-Length` (non-seekable unless `Accept-Ranges: bytes`).
  - `403` / `416`: `403` = expired/refused URL; `416` = invalid/out-of-bounds range.
- **CDN Routing:** `ProxyRouter::remember_stream_host(source_id, url)` ensures CDN fetches inherit the source's proxy route.

---

## 6. SABR Protocol Feasibility

- **Protocol (`engine.ts`, `ShakaPlayerAdapter.ts`):**
  - `SABR` (`application/vnd.yt-ump`) is a Google-proprietary **protobuf-over-HTTP-POST** + **UMP (Universal Media Part)** binary framing protocol.
  - Requires `server_abr_streaming_url` (deciphered via player JS), `video_playback_ustreamer_config`, `SabrStreamingAdapter` state machine (player time, buffered ranges, `sabrContextUpdate` / `redirect` / `streamProtectionStatus`), `WebPoMinter` cold-start & real PoTokens, and `SabrUmpProcessor` UMP chunk demuxing.
- **Stage 2C Assessment:** Full `SABR` + UMP state machine is **not** justified as a blind custom rewrite in Stage 2C without an official Rust UMP/SABR spec or verified `VISIONOS` fallback first. Stage 2C will isolate `SabrTransport` behind a clear boundary/error (`UnsupportedTransport("SABR streaming is not yet implemented")`) while implementing full `VISIONOS` / direct progressive `Range` transport and `PlayerCipherSolver` / `PoTokenProvider` abstractions.
