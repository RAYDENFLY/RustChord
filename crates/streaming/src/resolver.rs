use std::sync::Arc;

use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;
use tracing::warn;

use crate::addon::models::parse_track_key;
use crate::source::{
    MusicSource, ResolvedStream, SourceError, SourceId, SourceTrack, StreamRequest,
};

/// Maximum concurrent source queries during a fan-out search/resolve.
const DEFAULT_MAX_CONCURRENCY: usize = 6;

/// Result of a multi-source search, preserving per-source errors without failing siblings.
#[derive(Debug, Default)]
pub struct SearchOutcome {
    pub tracks: Vec<SourceTrack>,
    pub errors: Vec<(SourceId, SourceError)>,
}

/// Orchestrates multiple `MusicSource` providers with priority ranking, concurrency bounds,
/// fault isolation, and cancellation.
pub struct SourceResolver {
    sources: Vec<Arc<dyn MusicSource>>,
    concurrency: Arc<Semaphore>,
}

impl Default for SourceResolver {
    fn default() -> Self {
        Self::new(Vec::new())
    }
}

impl SourceResolver {
    pub fn new(sources: Vec<Arc<dyn MusicSource>>) -> Self {
        Self {
            sources,
            concurrency: Arc::new(Semaphore::new(DEFAULT_MAX_CONCURRENCY)),
        }
    }

    pub fn sources(&self) -> &[Arc<dyn MusicSource>] {
        &self.sources
    }

    /// Searches all configured sources concurrently, isolating any failing source.
    pub async fn search_all(
        &self,
        query: &str,
        request: &StreamRequest,
        cancel: CancellationToken,
    ) -> SearchOutcome {
        let trimmed = query.trim();
        if trimmed.is_empty() || cancel.is_cancelled() {
            return SearchOutcome::default();
        }

        let mut set: JoinSet<(usize, SourceId, Result<Vec<SourceTrack>, SourceError>)> =
            JoinSet::new();

        for (idx, source) in self.sources.iter().enumerate() {
            let source = Arc::clone(source);
            let permit_sem = Arc::clone(&self.concurrency);
            let query_owned = trimmed.to_string();
            let req = request.clone();
            let child_cancel = cancel.child_token();

            set.spawn(async move {
                let id = source.id().to_string();
                let Ok(_permit) = permit_sem.acquire_owned().await else {
                    return (idx, id, Err(SourceError::Cancelled));
                };
                if child_cancel.is_cancelled() {
                    return (idx, id, Err(SourceError::Cancelled));
                }
                let res = source.search(&query_owned, &req, child_cancel).await;
                (idx, id, res)
            });
        }

        let mut indexed_results: Vec<(usize, Vec<SourceTrack>)> = Vec::new();
        let mut errors = Vec::new();

        while let Some(joined) = set.join_next().await {
            match joined {
                Ok((idx, _id, Ok(tracks))) => indexed_results.push((idx, tracks)),
                Ok((_idx, id, Err(SourceError::Cancelled))) => {
                    errors.push((id, SourceError::Cancelled));
                }
                Ok((_idx, id, Err(err))) => {
                    warn!(source_id = %id, %err, "Source search failed; isolating fault");
                    errors.push((id, err));
                }
                Err(join_err) => {
                    warn!(%join_err, "Source search task panicked/aborted");
                }
            }
        }

        // Preserve configured source priority order and deduplicate only identical track keys
        indexed_results.sort_by_key(|(idx, _)| *idx);
        let mut seen_keys = std::collections::HashSet::new();
        let tracks = indexed_results
            .into_iter()
            .flat_map(|(_, list)| list)
            .filter(|t| seen_keys.insert(t.track_key.clone()))
            .collect();

        SearchOutcome { tracks, errors }
    }

    /// Resolves a stream directly by `track_key` (`src:{configId}::{trackId}`).
    pub async fn resolve_track(
        &self,
        track: &SourceTrack,
        request: &StreamRequest,
        cancel: CancellationToken,
    ) -> Result<ResolvedStream, SourceError> {
        if cancel.is_cancelled() {
            return Err(SourceError::Cancelled);
        }

        if let Some((config_id, _)) = parse_track_key(&track.track_key)
            && let Some(source) = self.sources.iter().find(|s| s.id() == config_id)
        {
            return source.resolve_stream(track, request, cancel).await;
        }

        if let Some(source) = self.sources.iter().find(|s| s.id() == track.source_id) {
            return source.resolve_stream(track, request, cancel).await;
        }

        Err(SourceError::NotFound)
    }

    /// Searches and resolves the best playable stream across all eligible sources (`bestAcross`),
    /// isolating failing sources and returning the highest-quality stream.
    pub async fn resolve_best(
        &self,
        query: &str,
        request: &StreamRequest,
        cancel: CancellationToken,
    ) -> Result<ResolvedStream, SourceError> {
        if cancel.is_cancelled() {
            return Err(SourceError::Cancelled);
        }

        let mut set: JoinSet<(usize, Result<ResolvedStream, SourceError>)> = JoinSet::new();

        for (idx, source) in self.sources.iter().enumerate() {
            let source = Arc::clone(source);
            let permit_sem = Arc::clone(&self.concurrency);
            let query_owned = query.to_string();
            let req = request.clone();
            let child_cancel = cancel.child_token();

            set.spawn(async move {
                let Ok(_permit) = permit_sem.acquire_owned().await else {
                    return (idx, Err(SourceError::Cancelled));
                };
                if child_cancel.is_cancelled() {
                    return (idx, Err(SourceError::Cancelled));
                }
                let tracks = match source
                    .search(&query_owned, &req, child_cancel.clone())
                    .await
                {
                    Ok(t) => t,
                    Err(e) => return (idx, Err(e)),
                };
                let Some(first) = tracks.into_iter().next() else {
                    return (idx, Err(SourceError::NotFound));
                };
                let stream = source.resolve_stream(&first, &req, child_cancel).await;
                (idx, stream)
            });
        }

        let mut candidates: Vec<(usize, ResolvedStream)> = Vec::new();
        let mut last_err = SourceError::NotFound;

        while let Some(joined) = set.join_next().await {
            match joined {
                Ok((idx, Ok(stream))) => candidates.push((idx, stream)),
                Ok((_, Err(err))) => {
                    if !matches!(err, SourceError::NotFound | SourceError::Cancelled) {
                        last_err = err;
                    }
                }
                Err(_) => {}
            }
        }

        if candidates.is_empty() {
            return Err(if cancel.is_cancelled() {
                SourceError::Cancelled
            } else {
                last_err
            });
        }

        // Pick best quality first, breaking ties by configured source priority (lowest idx)
        candidates.sort_by(|(idx_a, a), (idx_b, b)| {
            b.metadata
                .quality_score()
                .cmp(&a.metadata.quality_score())
                .then_with(|| idx_a.cmp(idx_b))
        });

        Ok(candidates.into_iter().next().unwrap().1)
    }
}
