use std::collections::BTreeMap;
use std::time::Duration;

use reqwest::header::{
    ACCEPT_RANGES, CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue,
    RANGE,
};
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::proxy::ProxyRouter;
use crate::youtube::player::error::PlayerError;

/// Upstream `StreamResolver.AUTH_BOUNDARY_BYTES` (1 MiB) and `PROBE_READ_BYTES` (16 KiB).
pub const AUTH_BOUNDARY_BYTES: u64 = 1024 * 1024;
pub const DEFAULT_RANGE_CHUNK_BYTES: u64 = 1024 * 1024;
pub const PROBE_READ_BYTES: usize = 16 * 1024;
const PROBE_TIMEOUT: Duration = Duration::from_secs(6);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContentRange {
    pub start: u64,
    pub end: u64,
    pub total: Option<u64>,
}

impl ContentRange {
    /// Parses `Content-Range: bytes <start>-<end>/<total|*>`.
    pub fn parse(header: &str) -> Result<Self, PlayerError> {
        let trimmed = header.trim();
        let rest = trimmed
            .strip_prefix("bytes ")
            .or_else(|| trimmed.strip_prefix("BYTES "))
            .ok_or_else(|| PlayerError::InvalidContentRange(trimmed.to_string()))?;

        let (range_part, total_part) = rest
            .split_once('/')
            .ok_or_else(|| PlayerError::InvalidContentRange(trimmed.to_string()))?;

        let total = if total_part.trim() == "*" {
            None
        } else {
            let t: u64 = total_part
                .trim()
                .parse()
                .map_err(|_| PlayerError::InvalidContentRange(trimmed.to_string()))?;
            Some(t)
        };

        let (start_s, end_s) = range_part
            .split_once('-')
            .ok_or_else(|| PlayerError::InvalidContentRange(trimmed.to_string()))?;
        let start: u64 = start_s
            .trim()
            .parse()
            .map_err(|_| PlayerError::InvalidContentRange(trimmed.to_string()))?;
        let end: u64 = end_s
            .trim()
            .parse()
            .map_err(|_| PlayerError::InvalidContentRange(trimmed.to_string()))?;

        if end < start || total.is_some_and(|t| end >= t) {
            return Err(PlayerError::InvalidContentRange(trimmed.to_string()));
        }

        Ok(Self { start, end, total })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RangeProbeResult {
    pub status: u16,
    pub content_type: Option<String>,
    pub total_length: Option<u64>,
    pub seekable: bool,
    pub bytes_read: usize,
}

/// Progressive HTTP Range transport matching `ChunkedDataSource.kt` and `StreamResolver.probe()`.
pub struct ProgressiveRangeTransport;

impl ProgressiveRangeTransport {
    /// Probes a resolved stream URL using a bounded `Range` request (past 1 MiB when `clen` allows).
    pub async fn probe_stream(
        url: &str,
        headers: &BTreeMap<String, String>,
        proxy_router: &ProxyRouter,
        source_id: &str,
        cancel: CancellationToken,
    ) -> Result<RangeProbeResult, PlayerError> {
        if cancel.is_cancelled() {
            return Err(PlayerError::Cancelled);
        }

        proxy_router.remember_stream_host(source_id, url);
        let client = proxy_router
            .client_for(Some(source_id), Some(url))
            .map_err(|e| PlayerError::Proxy(e.to_string()))?;

        let clen = Url::parse(url).ok().and_then(|u| {
            u.query_pairs()
                .find(|(k, _)| k == "clen")
                .and_then(|(_, v)| v.parse::<u64>().ok())
        });

        let start = if clen.is_some_and(|len| len > AUTH_BOUNDARY_BYTES + PROBE_READ_BYTES as u64) {
            AUTH_BOUNDARY_BYTES
        } else {
            0
        };
        let end = match clen {
            Some(len) => (start + DEFAULT_RANGE_CHUNK_BYTES).min(len) - 1,
            None => start + DEFAULT_RANGE_CHUNK_BYTES - 1,
        };

        let mut req_headers = to_reqwest_headers(headers);
        req_headers.insert(
            RANGE,
            HeaderValue::from_str(&format!("bytes={start}-{end}"))
                .map_err(|e| PlayerError::InvalidResponse(e.to_string()))?,
        );

        let fut = client
            .get(url)
            .headers(req_headers)
            .timeout(PROBE_TIMEOUT)
            .send();

        let mut resp = tokio::select! {
            _ = cancel.cancelled() => return Err(PlayerError::Cancelled),
            res = fut => res.map_err(|e| PlayerError::Network(e.to_string()))?,
        };

        let status = resp.status().as_u16();
        if matches!(status, 403 | 404 | 410) {
            return Err(PlayerError::ExpiredOrRefused { status });
        }
        if status == 416 {
            return Err(PlayerError::InvalidRange);
        }
        if status != 200 && status != 206 {
            return Err(PlayerError::Network(format!("unexpected HTTP {status}")));
        }

        let content_type = resp
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);

        let (total_length, seekable) = if status == 206 {
            let cr_raw = resp
                .headers()
                .get(CONTENT_RANGE)
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| {
                    PlayerError::InvalidContentRange("missing Content-Range on 206".into())
                })?;
            let cr = ContentRange::parse(cr_raw)?;
            (cr.total.or(clen), true)
        } else {
            // HTTP 200 fallback
            let len = resp
                .headers()
                .get(CONTENT_LENGTH)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.parse::<u64>().ok())
                .or(clen);
            let accepts_ranges = resp
                .headers()
                .get(ACCEPT_RANGES)
                .and_then(|v| v.to_str().ok())
                .is_some_and(|v| v.eq_ignore_ascii_case("bytes"));
            (len, accepts_ranges)
        };

        // Read at most PROBE_READ_BYTES without downloading the whole track into memory
        let mut bytes_read = 0usize;
        while bytes_read < PROBE_READ_BYTES {
            let chunk_fut = resp.chunk();
            let chunk = tokio::select! {
                _ = cancel.cancelled() => return Err(PlayerError::Cancelled),
                res = chunk_fut => res.map_err(|e| PlayerError::Network(e.to_string()))?,
            };
            let Some(bytes) = chunk else {
                break;
            };
            bytes_read += bytes.len();
        }

        Ok(RangeProbeResult {
            status,
            content_type,
            total_length,
            seekable,
            bytes_read,
        })
    }

    /// Fetches a single bounded byte range (`<= DEFAULT_RANGE_CHUNK_BYTES`) without buffering whole files.
    pub async fn fetch_chunk(
        url: &str,
        start: u64,
        len: u64,
        headers: &BTreeMap<String, String>,
        proxy_router: &ProxyRouter,
        source_id: &str,
        cancel: CancellationToken,
    ) -> Result<(Vec<u8>, Option<u64>, bool), PlayerError> {
        if cancel.is_cancelled() {
            return Err(PlayerError::Cancelled);
        }
        let clamped_len = len.clamp(1, DEFAULT_RANGE_CHUNK_BYTES);
        let end = start.saturating_add(clamped_len - 1);

        let client = proxy_router
            .client_for(Some(source_id), Some(url))
            .map_err(|e| PlayerError::Proxy(e.to_string()))?;

        let mut req_headers = to_reqwest_headers(headers);
        req_headers.insert(
            RANGE,
            HeaderValue::from_str(&format!("bytes={start}-{end}"))
                .map_err(|e| PlayerError::InvalidResponse(e.to_string()))?,
        );

        let fut = client
            .get(url)
            .headers(req_headers)
            .timeout(Duration::from_secs(15))
            .send();

        let mut resp = tokio::select! {
            _ = cancel.cancelled() => return Err(PlayerError::Cancelled),
            res = fut => res.map_err(|e| PlayerError::Network(e.to_string()))?,
        };

        let status = resp.status().as_u16();
        if matches!(status, 403 | 404 | 410) {
            return Err(PlayerError::ExpiredOrRefused { status });
        }
        if status == 416 {
            return Err(PlayerError::InvalidRange);
        }
        if status != 200 && status != 206 {
            return Err(PlayerError::Network(format!("unexpected HTTP {status}")));
        }

        let (total_length, seekable) = if status == 206 {
            let cr_raw = resp
                .headers()
                .get(CONTENT_RANGE)
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| {
                    PlayerError::InvalidContentRange("missing Content-Range on 206".into())
                })?;
            let cr = ContentRange::parse(cr_raw)?;
            if cr.start != start {
                return Err(PlayerError::InvalidContentRange(format!(
                    "expected start {start}, got {}",
                    cr.start
                )));
            }
            (cr.total, true)
        } else {
            let len = resp
                .headers()
                .get(CONTENT_LENGTH)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.parse::<u64>().ok());
            (len, false)
        };

        let mut buf = Vec::with_capacity(clamped_len as usize);
        while buf.len() < clamped_len as usize {
            let chunk_fut = resp.chunk();
            let chunk = tokio::select! {
                _ = cancel.cancelled() => return Err(PlayerError::Cancelled),
                res = chunk_fut => res.map_err(|e| PlayerError::Network(e.to_string()))?,
            };
            let Some(bytes) = chunk else {
                break;
            };
            let remaining = (clamped_len as usize).saturating_sub(buf.len());
            buf.extend_from_slice(&bytes[..bytes.len().min(remaining)]);
        }

        Ok((buf, total_length, seekable))
    }
}

fn to_reqwest_headers(map: &BTreeMap<String, String>) -> HeaderMap {
    let mut out = HeaderMap::new();
    for (k, v) in map {
        if let (Ok(name), Ok(val)) = (
            HeaderName::from_bytes(k.as_bytes()),
            HeaderValue::from_str(v),
        ) {
            out.insert(name, val);
        }
    }
    out
}
