use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::sync::Arc;

use bitchord_streaming::youtube::player::PlayerError;
use bitchord_streaming::youtube::player::transport::{
    DEFAULT_RANGE_CHUNK_BYTES, ProgressiveRangeTransport,
};
use bitchord_streaming::{ProxyRouter, ResolvedStream, StreamTarget};
use symphonia::core::io::MediaSource;
use tokio::runtime::Handle;
use tokio_util::sync::CancellationToken;

use crate::error::DecodeError;

const MAX_CACHED_CHUNKS: usize = 4; // 4 x 1 MiB = 4 MiB bounded read-ahead cache

/// Progressive HTTP `MediaSource` backed by `ProgressiveRangeTransport::fetch_chunk`.
/// Never downloads the entire remote track into memory; caches at most 4 MiB of chunks.
pub struct ProgressiveHttpMediaSource {
    url: String,
    headers: BTreeMap<String, String>,
    source_id: String,
    proxy_router: Arc<ProxyRouter>,
    rt_handle: Handle,
    cancel: CancellationToken,
    pos: u64,
    total_len: Option<u64>,
    seekable: bool,
    chunks: HashMap<u64, (u64, Vec<u8>)>,
    access_seq: u64,
}

impl ProgressiveHttpMediaSource {
    pub fn from_stream(
        url: String,
        stream: &ResolvedStream,
        proxy_router: Arc<ProxyRouter>,
        rt_handle: Handle,
        cancel: CancellationToken,
    ) -> Self {
        Self {
            url,
            headers: stream.headers.clone(),
            source_id: stream.source_id.clone(),
            proxy_router,
            rt_handle,
            cancel,
            pos: 0,
            total_len: stream.metadata.content_length,
            seekable: stream.metadata.seekable,
            chunks: HashMap::new(),
            access_seq: 0,
        }
    }

    fn fetch_chunk_at(&mut self, chunk_index: u64) -> io::Result<Vec<u8>> {
        if self.cancel.is_cancelled() {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "stream cancelled",
            ));
        }

        if let Some((seq, data)) = self.chunks.get_mut(&chunk_index) {
            self.access_seq += 1;
            *seq = self.access_seq;
            return Ok(data.clone());
        }

        let start = chunk_index.saturating_mul(DEFAULT_RANGE_CHUNK_BYTES);
        let url = self.url.clone();
        let headers = self.headers.clone();
        let proxy = Arc::clone(&self.proxy_router);
        let sid = self.source_id.clone();
        let cancel = self.cancel.clone();

        let res = self.rt_handle.block_on(async move {
            ProgressiveRangeTransport::fetch_chunk(
                &url,
                start,
                DEFAULT_RANGE_CHUNK_BYTES,
                &headers,
                &proxy,
                &sid,
                cancel,
            )
            .await
        });

        match res {
            Ok((bytes, total, rng_seekable)) => {
                if let Some(t) = total {
                    self.total_len = Some(t);
                }
                if !rng_seekable && start == 0 {
                    self.seekable = false;
                }
                if self.chunks.len() >= MAX_CACHED_CHUNKS
                    && let Some(oldest) = self
                        .chunks
                        .iter()
                        .min_by_key(|(_, (seq, _))| *seq)
                        .map(|(k, _)| *k)
                {
                    self.chunks.remove(&oldest);
                }
                self.access_seq += 1;
                self.chunks
                    .insert(chunk_index, (self.access_seq, bytes.clone()));
                Ok(bytes)
            }
            Err(PlayerError::Cancelled) => {
                Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"))
            }
            Err(PlayerError::ExpiredOrRefused { status }) => Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("HTTP {status}"),
            )),
            Err(PlayerError::InvalidRange) => Ok(Vec::new()),
            Err(err) => Err(io::Error::other(err.to_string())),
        }
    }
}

impl Read for ProgressiveHttpMediaSource {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        if let Some(total) = self.total_len
            && self.pos >= total
        {
            return Ok(0);
        }

        let chunk_idx = self.pos / DEFAULT_RANGE_CHUNK_BYTES;
        let offset_in_chunk = (self.pos % DEFAULT_RANGE_CHUNK_BYTES) as usize;
        let chunk = self.fetch_chunk_at(chunk_idx)?;
        if offset_in_chunk >= chunk.len() {
            return Ok(0);
        }
        let avail = &chunk[offset_in_chunk..];
        let to_copy = avail.len().min(buf.len());
        buf[..to_copy].copy_from_slice(&avail[..to_copy]);
        self.pos = self.pos.saturating_add(to_copy as u64);
        Ok(to_copy)
    }
}

impl Seek for ProgressiveHttpMediaSource {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        if !self.seekable {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "HTTP stream does not support seeking",
            ));
        }
        let next: i128 = match pos {
            SeekFrom::Start(n) => n as i128,
            SeekFrom::Current(delta) => self.pos as i128 + delta as i128,
            SeekFrom::End(delta) => {
                let total = self.total_len.ok_or_else(|| {
                    io::Error::new(io::ErrorKind::Unsupported, "unknown content length")
                })?;
                total as i128 + delta as i128
            }
        };
        if next < 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "negative seek position",
            ));
        }
        self.pos = next as u64;
        Ok(self.pos)
    }
}

impl MediaSource for ProgressiveHttpMediaSource {
    fn is_seekable(&self) -> bool {
        self.seekable
    }

    fn byte_len(&self) -> Option<u64> {
        self.total_len
    }
}

/// Opens a `ResolvedStream` as a Symphonia `MediaSource` + optional extension hint.
pub fn open_media_source(
    stream: &ResolvedStream,
    proxy_router: Arc<ProxyRouter>,
    rt_handle: Handle,
    cancel: CancellationToken,
) -> Result<(Box<dyn MediaSource>, Option<String>), DecodeError> {
    if cancel.is_cancelled() {
        return Err(DecodeError::Cancelled);
    }

    match &stream.target {
        StreamTarget::LocalPath(path) => {
            let file = File::open(path)?;
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .map(str::to_string);
            Ok((Box::new(file), ext))
        }
        StreamTarget::HttpUrl(url) => {
            let src = ProgressiveHttpMediaSource::from_stream(
                url.clone(),
                stream,
                proxy_router,
                rt_handle,
                cancel,
            );
            let ext = stream
                .metadata
                .mime_type
                .as_deref()
                .and_then(|m| m.split('/').nth(1))
                .map(|s| {
                    s.split(';')
                        .next()
                        .unwrap_or("")
                        .trim()
                        .to_ascii_lowercase()
                })
                .and_then(|sub| match sub.as_str() {
                    "" => None,
                    "mpeg" => Some("mp3".to_string()),
                    "mp4" | "x-m4a" | "aac" => Some("m4a".to_string()),
                    "x-flac" => Some("flac".to_string()),
                    "x-wav" | "wave" => Some("wav".to_string()),
                    other => Some(other.to_string()),
                });
            Ok((Box::new(src), ext))
        }
        StreamTarget::Manifest { kind, .. } => Err(DecodeError::Unsupported(format!(
            "{kind:?} segmented manifest decoding is not yet implemented in Stage 3A"
        ))),
    }
}
