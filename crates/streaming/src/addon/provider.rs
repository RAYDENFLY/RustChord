use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use crate::addon::client::AddonClient;
use crate::addon::format::{extract_audio_meta, extract_transport, is_valid_stream_url};
use crate::addon::models::{AddonStream, AddonTrack, track_key};
use crate::source::{
    MusicSource, ResolvedStream, SourceError, SourceHealth, SourceKind, SourceTrack, StreamRequest,
    StreamTarget,
};

const STREAM_TTL: Duration = Duration::from_secs(5 * 60);

/// Adapts an `AddonClient` into the unified `MusicSource` trait.
pub struct AddonProvider {
    client: Arc<AddonClient>,
    user_agent: String,
    last_health: RwLock<SourceHealth>,
}

impl AddonProvider {
    pub fn new(client: Arc<AddonClient>, app_version: &str) -> Self {
        Self {
            client,
            user_agent: format!(
                "BitChord/v{app_version} (desktop; {})",
                std::env::consts::OS
            ),
            last_health: RwLock::new(SourceHealth::Healthy),
        }
    }

    pub fn client(&self) -> &Arc<AddonClient> {
        &self.client
    }

    fn update_health(&self, health: SourceHealth) {
        if let Ok(mut w) = self.last_health.write() {
            *w = health;
        }
    }

    fn map_track(&self, track: AddonTrack) -> SourceTrack {
        let is_atmos = track.is_dolby_atmos();
        let is_hi_res = track.is_hi_res();
        let t_key = track_key(&self.client.config().id, &track.id);
        SourceTrack {
            source_id: self.client.config().id.clone(),
            source_kind: SourceKind::Addon,
            track_id: track.id,
            track_key: t_key,
            title: track.title,
            artist: track.artist,
            album: track.album,
            duration_secs: track.duration_secs,
            artwork_url: track.artwork_url,
            format_hint: if track.format.is_empty() {
                None
            } else {
                Some(track.format)
            },
            quality_hint: if track.audio_quality.is_empty() {
                None
            } else {
                Some(track.audio_quality)
            },
            provider: track.provider,
            is_atmos,
            is_hi_res,
            fallback_stream_url: track.stream_url,
            artist_id: None,
        }
    }

    fn build_resolved_stream(
        &self,
        track: &SourceTrack,
        stream: &AddonStream,
    ) -> Result<ResolvedStream, SourceError> {
        if stream.is_encrypted {
            return Err(SourceError::EncryptedStream);
        }
        if !is_valid_stream_url(&stream.url) {
            return Err(SourceError::MalformedUrl(stream.url.clone()));
        }

        let meta = extract_audio_meta(stream);
        if meta.is_atmos {
            // Desktop cannot natively decode Dolby Atmos E-AC-3 JOC / AC-4 in Phase 2/3
            return Err(SourceError::UnsupportedCodec(
                "Dolby Atmos is not supported on desktop".into(),
            ));
        }

        let target = match extract_transport(stream) {
            Some(kind) => StreamTarget::Manifest {
                url: stream.url.clone(),
                kind,
            },
            None => StreamTarget::HttpUrl(stream.url.clone()),
        };

        let mut headers = BTreeMap::new();
        headers.insert("User-Agent".to_string(), self.user_agent.clone());

        Ok(ResolvedStream {
            source_id: self.client.config().id.clone(),
            source_kind: SourceKind::Addon,
            track_key: track.track_key.clone(),
            target,
            headers,
            metadata: meta,
            resolved_at: Instant::now(),
            ttl: STREAM_TTL,
        })
    }
}

#[async_trait]
impl MusicSource for AddonProvider {
    fn id(&self) -> &str {
        &self.client.config().id
    }

    fn display_name(&self) -> &str {
        &self.client.config().id
    }

    fn kind(&self) -> SourceKind {
        SourceKind::Addon
    }

    fn health(&self) -> SourceHealth {
        self.last_health
            .read()
            .map(|g| g.clone())
            .unwrap_or(SourceHealth::Healthy)
    }

    async fn search(
        &self,
        query: &str,
        request: &StreamRequest,
        cancel: CancellationToken,
    ) -> Result<Vec<SourceTrack>, SourceError> {
        let res = self
            .client
            .search(
                query,
                request.target_title.as_deref(),
                request.target_artist.as_deref(),
                request.quality_tier,
                request.stereo_only,
                cancel,
            )
            .await;

        match res {
            Ok(tracks) => {
                self.update_health(SourceHealth::Healthy);
                Ok(tracks.into_iter().map(|t| self.map_track(t)).collect())
            }
            Err(err) => {
                record_error_health(self, &err);
                Err(err)
            }
        }
    }

    async fn track_details(
        &self,
        track_id: &str,
        cancel: CancellationToken,
    ) -> Result<SourceTrack, SourceError> {
        let tracks = self
            .client
            .search(
                track_id,
                None,
                None,
                crate::source::QualityTier::Lossless,
                false,
                cancel,
            )
            .await?;
        tracks
            .into_iter()
            .find(|t| t.id == track_id)
            .map(|t| self.map_track(t))
            .ok_or(SourceError::NotFound)
    }

    async fn resolve_stream(
        &self,
        track: &SourceTrack,
        request: &StreamRequest,
        cancel: CancellationToken,
    ) -> Result<ResolvedStream, SourceError> {
        let res = self
            .client
            .stream(
                &track.track_id,
                request.quality_tier,
                request.stereo_only,
                cancel,
            )
            .await;

        match res {
            Ok(stream) if !stream.url.is_empty() => {
                self.update_health(SourceHealth::Healthy);
                self.build_resolved_stream(track, &stream)
            }
            Ok(stream) => {
                if let Some(fallback_url) = &track.fallback_stream_url {
                    let fb = AddonStream {
                        url: fallback_url.clone(),
                        format: track.format_hint.clone().unwrap_or_default(),
                        audio_quality: track.quality_hint.clone().unwrap_or_default(),
                        ..Default::default()
                    };
                    return self.build_resolved_stream(track, &fb);
                }
                Err(SourceError::Unavailable(stream.error.unwrap_or_else(
                    || "Addon returned empty stream URL".into(),
                )))
            }
            Err(err) => {
                if let Some(fallback_url) = &track.fallback_stream_url {
                    let fb = AddonStream {
                        url: fallback_url.clone(),
                        format: track.format_hint.clone().unwrap_or_default(),
                        audio_quality: track.quality_hint.clone().unwrap_or_default(),
                        ..Default::default()
                    };
                    return self.build_resolved_stream(track, &fb);
                }
                record_error_health(self, &err);
                Err(err)
            }
        }
    }
}

fn record_error_health(provider: &AddonProvider, err: &SourceError) {
    match err {
        SourceError::RateLimited { retry_after } => {
            provider.update_health(SourceHealth::RateLimited {
                retry_after: *retry_after,
            })
        }
        SourceError::AuthRequired | SourceError::AuthRejected(_) => {
            provider.update_health(SourceHealth::AuthRequired)
        }
        SourceError::Unavailable(reason) | SourceError::Network(reason) => {
            provider.update_health(SourceHealth::Unavailable {
                reason: reason.clone(),
            })
        }
        SourceError::NotFound | SourceError::Cancelled => {}
        other => provider.update_health(SourceHealth::Unavailable {
            reason: other.to_string(),
        }),
    }
}
