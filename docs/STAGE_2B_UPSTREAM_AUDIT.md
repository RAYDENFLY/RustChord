# Stage 2B Upstream Audit — Innertube (`WEB_REMIX`) & `ProxyRouter`

> **Audited Sources:**
> - `upstream/BitChord/shared/src/jvmSharedMain/kotlin/com/music/bitchord/data/innertube/Innertube.kt`
> - `upstream/BitChord/shared/src/jvmSharedMain/kotlin/com/music/bitchord/data/innertube/InnertubeParser.kt`
> - `upstream/BitChord/shared/src/jvmSharedMain/kotlin/com/music/bitchord/data/innertube/DataSyncId.kt`
> - `upstream/BitChord/shared/src/jvmSharedMain/kotlin/com/music/bitchord/data/innertube/LocaleTags.kt`
> - `upstream/BitChord/shared/src/commonMain/kotlin/com/music/bitchord/data/innertube/Models.kt`
> - `upstream/BitChord/shared/src/jvmSharedMain/kotlin/com/music/bitchord/data/proxy/ProxyRouter.kt`
> - `upstream/BitChord/shared/src/jvmSharedMain/kotlin/com/music/bitchord/data/proxy/ProxyConfig.kt`
> - `upstream/BitChord-PC/app/src/playback/youtube/innertube.ts` & `extension/lib/ytAuth.ts`

---

## 1. Innertube `WEB_REMIX` Client Configuration

- **Base URL:** `https://music.youtube.com/youtubei/v1` (`MUSIC_BASE`)
- **Client Identity:**
  - `clientName = "WEB_REMIX"`
  - `X-YouTube-Client-Name = "67"` (`WEB_REMIX_CLIENT_ID`)
  - `clientVersion` fallback: `"1.20250101.01.00"` (`WEB_REMIX_VERSION`), dynamically refreshed from `https://music.youtube.com/` `ytcfg` `"INNERTUBE_CLIENT_VERSION"`.
- **Locale Defaults (`LocaleTags.kt`):**
  - `hl`: `"en"` (or `"zh-TW"` / `"zh-CN"` / active app language).
  - `gl`: `"US"` for browse/home; `searchRegion` omits `gl` (unless `zh-Hant` → `"TW"`, `zh-Hans` → `"SG"`) for `search`, `searchContinuation`, and `searchSuggestions`.
- **Query Parameters on Every Call:** `prettyPrint=false&hl=<hl>` (plus `ctoken=<token>&continuation=<token>&type=next` on continuation requests).
- **Request Headers:**
  - `Content-Type: application/json`
  - `X-Origin: https://music.youtube.com`
  - `Origin: https://music.youtube.com`
  - `Referer: https://music.youtube.com/`
  - `X-YouTube-Client-Name: 67`
  - `X-YouTube-Client-Version: <webRemixVersion>`
  - `Accept-Language: <acceptLanguageHeader>`
  - `X-Goog-Visitor-Id: <visitorData>` (when available)
  - Authenticated only (when `cookie != null`):
    - `Cookie: <cookie>`
    - `X-Goog-AuthUser: <authUser>` (default `"0"`)
    - `X-Goog-PageId: <pageId>` (when brand channel / delegated session ID is set)
    - `Authorization: SAPISIDHASH <unix_sec>_<sha1_hex>`
- **Request JSON Context:**
  ```json
  {
    "context": {
      "client": {
        "clientName": "WEB_REMIX",
        "clientVersion": "1.20250101.01.00",
        "hl": "en",
        "gl": "US",
        "visitorData": "..."
      },
      "user": {
        "lockedSafetyMode": false,
        "onBehalfOfUser": "..."
      },
      "request": { "useSsl": true }
    }
  }
  ```

---

## 2. Visitor ID & `SAPISIDHASH` Authentication

- **Visitor ID (`fetchVisitorData`):**
  - `GET https://www.youtube.com/sw.js_data`
  - Strip anti-XSSI prefix (`substringAfter("\n", body.drop(5))`), parse JSON, depth-first scan for first string matching `Cg[A-Za-z0-9_%-]{40,}`.
  - Fallback: extract `responseContext.visitorData` from Innertube responses.
- **`SAPISIDHASH`:**
  - Cookie lookup priority: `SAPISID`, `__Secure-3PAPISID`, `__Secure-1PAPISID`.
  - Formula: `SHA-1("<unix_timestamp_sec> <sapisid> https://music.youtube.com")` as lowercase hex → `SAPISIDHASH <ts>_<hex>`.
- **`ytcfg` Session Scope (`fetchSessionScope`):**
  - Scrapes `LOGGED_IN`, `DATASYNC_ID` (normalized across `"||"`), `DELEGATED_SESSION_ID`, `SESSION_INDEX`, `VISITOR_DATA`, `INNERTUBE_CLIENT_VERSION`.

---

## 3. Endpoints & Response Parsing (`InnertubeParser.kt`)

| Operation | Method & Path | Request Body | Primary Response JSON Paths |
| :--- | :--- | :--- | :--- |
| **Search** | `POST /search` | `{ context, query, params? }` | `musicCardShelfRenderer` (`onTap.watchEndpoint.videoId`, `onTap.browseEndpoint`), `musicShelfRenderer` → `musicResponsiveListItemRenderer` |
| **Search Suggestions** | `POST /music/get_search_suggestions` | `{ context, input }` | `searchSuggestionRenderer` (`navigationEndpoint.searchEndpoint.query` ?? `suggestion.runs`) + entity `musicResponsiveListItemRenderer` |
| **Browse Home / Album / Artist / Playlist** | `POST /browse` | `{ context, browseId, params? }` | Home: `singleColumnBrowseResultsRenderer.tabs[0].tabRenderer.content.sectionListRenderer.contents[*]` (`musicCarouselShelfRenderer`, `musicShelfRenderer`). Playlist/Album: `twoColumnBrowseResultsRenderer.secondaryContents` → `musicPlaylistShelfRenderer` / `musicShelfRenderer` + `musicResponsiveHeaderRenderer` / `musicDetailHeaderRenderer`. Artist: `musicImmersiveHeaderRenderer` / `musicVisualHeaderRenderer` + shelves. |
| **Continuations** | `POST /browse` or `/search` (`ctoken`, `continuation`, `type=next`) | `{ context, continuation }` | `continuationItemRenderer.continuationEndpoint.(continuationCommand \| commandExecutorCommand.commands[*].continuationCommand).token` or `nextContinuationData.continuation` |

- **Explicit Badge:** Recursive check for `"MUSIC_EXPLICIT_BADGE"` anywhere in item subtree.
- **Duration:** `M:SS` or `H:MM:SS` in `subtitle` runs (`" • "` separated) or `fixedColumns[*].musicResponsiveListItemFixedColumnRenderer.text.runs`.
- **Retries:** `Innertube.kt` retries transient `IOException` up to `3` attempts (`500ms`, `1000ms`), never retrying `HttpRequestTimeoutException` or HTTP `4xx`/`5xx` status codes directly.

---

## 4. `ProxyRouter` (`ProxyRouter.kt` & `ProxyConfig.kt`)

- **Protocols:** `HTTP`, `HTTPS`, `SOCKS5`.
- **Modes:** `Inherit` (system/global), `Direct` (bypass), `Custom`.
- **Precedence (`proxyFor(uri)`):**
  1. Per-host override (`byHost[host]`, including dynamically remembered CDN stream hosts)
  2. Per-source override (`bySource[sourceId]`)
  3. Global `ProxyConfig`
- **Fail-Closed:** If `Custom` or `Global` proxy is enabled but invalid/unconfigured, requests **must fail** with `SourceError::ProxyFailure` rather than falling back to direct connections.
- **Credential Redaction:** `ProxyConfig` redacts `password` in all `Debug`/`Display` output and logs.
