# Stage 7 Security Audit

- **Credential Storage**: `AddonAuth` persists session token + P-256 key encrypted via Windows DPAPI (`CRYPTPROTECT_UI_FORBIDDEN`) in `%APPDATA%\BitChord\addon_auth.dpapi`. `settings.toml` never stores proxy passwords or API secrets.
- **Log Redaction**: `diagnostics::redact_secrets` scrubs `X-BitChord-Token:`, `X-BitChord-Proof:`, `Authorization:`, `Cookie:`, `SAPISID`, `token=`, `sk=`, `api_sig=`, and `password=`.
- **Network Safety**: `AddonAuth` refuses non-HTTPS non-loopback URLs; `AddonClient` caps redirects (`3`) and bounds in-memory caches (`128` entries); `ArtworkCache` rejects images `> 8 MiB` and caps disk cache at `512` files.
- **Updater**: HTTPS-only GitHub Releases query (`updater.rs`) with `verify_sha256_hex`; unsigned dev builds are explicitly documented.
