# Addon Authentication Upstream Audit (Android vs Desktop vs Rust)

## 1. Upstream Call Chain

### Android (`upstream/BitChord/app/src/main/java/com/music/bitchord/data/sources/addon/AddonAuth.kt`)
1. **Detection (`AddonClient.kt` / `AddonModels.kt`)**:
   - `manifest.json` declares `bitchordAuth: true` (or `1`), **or** an Addon responds with `HTTP 401` + `WWW-Authenticate: BitChord ...`.
2. **Auth Service Discovery**:
   - Reads `BuildConfig.ADDON_AUTH_URL` (injected at release build time; blank in unconfigured open-source builds).
3. **Challenge (`GET $ADDON_AUTH_URL/v1/challenge`)**:
   - Returns `{ "challenge": "<b64url>", "serverTime": <epoch_ms> }`.
   - Computes NTP-style midpoint `clockOffsetMs = serverTime - (started + now) / 2`.
4. **Key Generation & Hardware Attestation**:
   - Generates an ECDSA P-256 (`secp256r1`) keypair in `AndroidKeyStore` with `.setAttestationChallenge(challenge)`.
   - Exports the Google-rooted X.509 attestation certificate chain.
5. **Token Issuance (`POST $ADDON_AUTH_URL/v1/attest`)**:
   - Sends `{ challenge, chain, testerCode? }`.
   - Receives `{ token, expiresAt, serverTime? }`.
   - Persists `{ token, alias, expiresAt, clockOffset }` in `EncryptedPrefs` (`bitchord_addon_auth_secure`).
6. **Request Signing (`headersFor(host, rejectedToken)`)**:
   - Refreshes token if `expiresAt - 5 min <= now` or `token == rejectedToken`.
   - Normalizes host (`trim().lowercase()`, strip `[]`, strip trailing `.`).
   - Signs `bitchord-addon-proof/v1\n{host}\n{timestampMs}\n{b64url(sha256(token))}` with ECDSA P-256 SHA-256 (converted from DER to raw 64-byte `r || s`).
   - Caches proof per `host|tokenHash` for `30 s` (`PROOF_REUSE_MS`).
   - Sends `X-BitChord-Token: <token>` and `X-BitChord-Proof: v1.<timestampMs>.<sig_b64url>`.

### Desktop Reference (`upstream/BitChord-PC/desktop/src/addons.ts`)
- Uses the exact same `X-BitChord-Token` and `X-BitChord-Proof` format, `bitchord-addon-proof/v1`, `30 s` proof reuse, `5 min` refresh window, and `15 min` refusal / `30 s` transient backoff.
- Replaces Android hardware attestation with `POST $AUTH_URL/v1/attest-desktop`:
  - Generates a P-256 EC keypair, exports public key JWK `{ kty, crv, x, y }`, signs `bitchord-desktop-attest/v1\n{challenge}` (IEEE-P1363 64-byte `r || s`), and sends `{ challenge, publicKey, signature, platform, version }`.

## 2. Rust Implementation Comparison (`crates/streaming/src/addon/auth.rs` & `crates/app/src/source_manager.rs`)

| Component | Upstream (`BitChord` / `BitChord-PC`) | Rust (`bitchord-rs`) | Status / Gap |
| --- | --- | --- | --- |
| Challenge & NTP clock offset | `GET /v1/challenge` + midpoint offset | Implemented in `AddonAuth::attest_desktop` | **Matches** |
| Desktop attestation payload | `POST /v1/attest-desktop` (`bitchord-desktop-attest/v1\n{challenge}`, JWK, IEEE-P1363) | Implemented in `AddonAuth::attest_desktop` | **Matches** |
| Proof header format | `v1.{ms}.{b64url(r||s)}` over `bitchord-addon-proof/v1\n{host}\n{ms}\n{tokenHash}` | Implemented in `AddonAuth::headers_for` | **Matches** |
| Loopback/HTTPS guard | Refuses non-loopback `http://` | `is_loopback_or_https` | **Matches** |
| Proof cache bound | Clears if `proofs.size > 64` | Unbounded `HashMap` | **Minor gap — cap at 64** |
| Secure credential persistence | `EncryptedPrefs` + `AndroidKeyStore` | Ephemeral in-memory only | **Gap — add Windows DPAPI store** |
| App wiring (`SourceManager`) | Uses `BuildConfig.ADDON_AUTH_URL` / `AUTH_URL` | Passed `None` unconditionally | **Gap — wire `BITCHORD_ADDON_AUTH_URL` env/config** |
| Auth service URL availability | Private release build secret (`ADDON_AUTH_URL`) | Not present in open-source repo | **External blocker for production servers** |
