use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use tokio_util::sync::CancellationToken;

use crate::proxy::ProxyRouter;
use crate::source::{QualityTier, ResolvedStream, SourceKind, StreamRequest, StreamTarget};
use crate::youtube::auth::InnertubeAuthState;
use crate::youtube::player::cipher::{NoopCipherSolver, PlayerCipherSolver};
use crate::youtube::player::client::PlayerApiClient;
use crate::youtube::player::error::PlayerError;
use crate::youtube::player::formats::{
    build_player_media_headers, extract_n_param, format_to_audio_meta, parse_signature_cipher,
    select_best_audio_format, set_query_param, validate_playability,
};
use crate::youtube::player::models::{PlayerClientKind, compute_expiry_ttl};
use crate::youtube::player::potoken::{PoTokenProvider, UnavailablePoTokenProvider};
use crate::youtube::player::transport::ProgressiveRangeTransport;

const MAX_RECENT_STREAMS: usize = 32;
const DEFAULT_URL_TTL: Duration = Duration::from_secs(20 * 60);

/// Resolves YouTube Music `videoId`s into unified `ResolvedStream`s.
pub struct YouTubeStreamResolver {
    player_api: Arc<PlayerApiClient>,
    proxy_router: Arc<ProxyRouter>,
    auth: Arc<InnertubeAuthState>,
    cipher: Arc<dyn PlayerCipherSolver>,
    potoken: Arc<dyn PoTokenProvider>,
    player_id: String,
    probe_streams: bool,
    recent: RwLock<HashMap<String, ResolvedStream>>,
}

impl YouTubeStreamResolver {
    pub fn new(
        player_api: Arc<PlayerApiClient>,
        proxy_router: Arc<ProxyRouter>,
        auth: Arc<InnertubeAuthState>,
    ) -> Self {
        Self {
            player_api,
            proxy_router,
            auth,
            cipher: Arc::new(NoopCipherSolver),
            potoken: Arc::new(UnavailablePoTokenProvider),
            player_id: "default".to_string(),
            probe_streams: true,
            recent: RwLock::new(HashMap::new()),
        }
    }

    pub fn with_cipher(
        mut self,
        cipher: Arc<dyn PlayerCipherSolver>,
        player_id: impl Into<String>,
    ) -> Self {
        self.cipher = cipher;
        self.player_id = player_id.into();
        self
    }

    pub fn with_potoken(mut self, potoken: Arc<dyn PoTokenProvider>) -> Self {
        self.potoken = potoken;
        self
    }

    pub fn with_probe(mut self, probe_streams: bool) -> Self {
        self.probe_streams = probe_streams;
        self
    }

    pub async fn resolve(
        &self,
        video_id: &str,
        request: &StreamRequest,
        cancel: CancellationToken,
    ) -> Result<ResolvedStream, PlayerError> {
        if cancel.is_cancelled() {
            return Err(PlayerError::Cancelled);
        }

        if let Ok(guard) = self.recent.read()
            && let Some(cached) = guard.get(video_id)
            && !cached.is_expired()
        {
            return Ok(cached.clone());
        }

        let max_kbps = match request.quality_tier {
            QualityTier::Lossless | QualityTier::High => None,
            QualityTier::Low => Some(96),
        };

        // Try VISIONOS first (direct, no WebPO), then WEB_REMIX
        let clients = [PlayerClientKind::VisionOs, PlayerClientKind::WebRemix];
        let mut last_err = PlayerError::NoAudioFormats;

        for client_kind in clients {
            if cancel.is_cancelled() {
                return Err(PlayerError::Cancelled);
            }
            match self
                .resolve_with_client(video_id, client_kind, max_kbps, cancel.clone())
                .await
            {
                Ok(resolved) => {
                    self.cache_recent(video_id, resolved.clone());
                    return Ok(resolved);
                }
                Err(PlayerError::Cancelled) => return Err(PlayerError::Cancelled),
                Err(err @ PlayerError::Proxy(_)) => return Err(err),
                Err(err) => {
                    if !(matches!(last_err, PlayerError::SabrNotSupported)
                        && matches!(err, PlayerError::PoTokenRequired(_)))
                    {
                        last_err = err;
                    }
                }
            }
        }

        Err(last_err)
    }

    async fn resolve_with_client(
        &self,
        video_id: &str,
        client_kind: PlayerClientKind,
        max_kbps: Option<u32>,
        cancel: CancellationToken,
    ) -> Result<ResolvedStream, PlayerError> {
        let player_pot = if client_kind.uses_web_po() {
            let vd = self
                .auth
                .snapshot()
                .visitor_data
                .unwrap_or_else(|| video_id.to_string());
            Some(self.potoken.mint_player_token(&vd).await?.value)
        } else {
            None
        };

        let resp = self
            .player_api
            .fetch_player(
                video_id,
                client_kind,
                player_pot.as_deref(),
                None,
                cancel.clone(),
            )
            .await?;
        validate_playability(&resp)?;

        let streaming = resp
            .streaming_data
            .as_ref()
            .ok_or(PlayerError::NoAudioFormats)?;

        let has_direct_audio = streaming
            .adaptive_formats
            .iter()
            .any(|f| f.is_audio_only() && (f.url.is_some() || f.raw_cipher().is_some()));

        if !has_direct_audio {
            if streaming.server_abr_streaming_url.is_some() {
                return Err(PlayerError::SabrNotSupported);
            }
            return Err(PlayerError::NoAudioFormats);
        }

        let format = select_best_audio_format(&streaming.adaptive_formats, max_kbps)?;
        let mut final_url = if let Some(direct_url) = &format.url {
            direct_url.clone()
        } else if let Some(raw_cipher) = format.raw_cipher() {
            let parts = parse_signature_cipher(raw_cipher)?;
            let deciphered = self
                .cipher
                .decipher_sig(&self.player_id, &parts.encrypted_sig)
                .await?;
            set_query_param(&parts.base_url, &parts.sig_param, &deciphered)?
        } else {
            return Err(PlayerError::NoAudioFormats);
        };

        if let Some(n_val) = extract_n_param(&final_url) {
            let transformed = self.cipher.transform_n(&self.player_id, &n_val).await?;
            final_url = set_query_param(&final_url, "n", &transformed)?;
        }

        if client_kind.uses_web_po() {
            let stream_pot = self.potoken.mint_stream_token(video_id).await?;
            final_url = set_query_param(&final_url, "pot", &stream_pot.value)?;
        }

        let ttl = compute_expiry_ttl(Some(&final_url), streaming.expires_in_seconds.as_deref())
            .unwrap_or(DEFAULT_URL_TTL);

        if ttl.is_zero() {
            return Err(PlayerError::ExpiredOrRefused { status: 403 });
        }

        let headers = build_player_media_headers(client_kind);
        let mut meta = format_to_audio_meta(format, &resp);

        if self.probe_streams {
            let probe = ProgressiveRangeTransport::probe_stream(
                &final_url,
                &headers,
                &self.proxy_router,
                "youtube-music",
                cancel,
            )
            .await?;
            if let Some(total) = probe.total_length {
                meta.content_length = Some(total);
            }
            meta.seekable = meta.seekable && probe.seekable;
        }

        Ok(ResolvedStream {
            source_id: "youtube-music".to_string(),
            source_kind: SourceKind::YouTubeMusic,
            track_key: format!("yt:{video_id}"),
            target: StreamTarget::HttpUrl(final_url),
            headers,
            metadata: meta,
            resolved_at: Instant::now(),
            ttl,
        })
    }

    fn cache_recent(&self, video_id: &str, stream: ResolvedStream) {
        if let Ok(mut w) = self.recent.write() {
            w.retain(|_, v| !v.is_expired());
            if !w.contains_key(video_id)
                && w.len() >= MAX_RECENT_STREAMS
                && let Some(oldest) = w
                    .iter()
                    .min_by_key(|(_, v)| v.resolved_at)
                    .map(|(k, _)| k.clone())
            {
                w.remove(&oldest);
            }
            w.insert(video_id.to_string(), stream);
        }
    }
}
