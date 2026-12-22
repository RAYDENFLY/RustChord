use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bitchord_library::ArtworkCache;
use bitchord_lyrics::{normalize_artist, normalize_title, primary_artist};
use bitchord_streaming::ProxyRouter;
use bitchord_streaming::youtube::{
    upgrade_hero_banner_url, upgrade_thumbnail_url, ytimg_fallback_urls,
};
use image::GenericImageView;
use lofty::file::TaggedFileExt;
use lofty::picture::PictureType;
use lofty::probe::Probe;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;

const MAX_ARTWORK_BYTES: usize = 8 * 1024 * 1024;
const MAX_ARTWORK_DIM: u32 = 1200;
const MAX_DECODED_CACHE_BYTES: usize = 48 * 1024 * 1024;
const MAX_DECODED_CACHE_ENTRIES: usize = 96;
const ARTWORK_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone)]
pub struct DecodedArtwork {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl DecodedArtwork {
    pub fn to_slint_image(&self) -> slint::Image {
        let buf = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(
            &self.rgba,
            self.width,
            self.height,
        );
        slint::Image::from_rgba8(buf)
    }

    /// Generates a low-res smoothed, burgundy-darkened ambient cover image (`64x64`)
    /// so Fullscreen Player and Mini Player can display a blurred cover backdrop at zero per-frame cost.
    pub fn to_blurred_ambient_image(&self) -> slint::Image {
        let dim = 64_u32;
        let Some(img) = image::RgbaImage::from_raw(self.width, self.height, self.rgba.clone())
        else {
            return self.to_slint_image();
        };
        let small = image::imageops::resize(&img, dim, dim, image::imageops::FilterType::Triangle);
        let blurred = image::imageops::blur(&small, 5.5);
        let mut raw = blurred.into_raw();
        for px in raw.as_chunks_mut::<4>().0.iter_mut() {
            // Keep ambient cover deeply subdued and burgundy-shifted (zero bright wash or neon cast)
            let r = px[0] as f32 * 0.36 + 16.0;
            let g = px[1] as f32 * 0.18 + 4.0;
            let b = (px[2] as f32 * 0.20 + 7.0).min(r * 0.58);
            px[0] = r.clamp(0.0, 255.0) as u8;
            px[1] = g.clamp(0.0, 255.0) as u8;
            px[2] = b.clamp(0.0, 255.0) as u8;
            px[3] = 255;
        }
        let buf = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(&raw, dim, dim);
        slint::Image::from_rgba8(buf)
    }

    /// Converts the decoded artwork into a high-contrast grayscale image for the Hero banner.
    pub fn to_grayscale_hero_image(&self) -> Option<slint::Image> {
        // Never upscale tiny thumbnails (60-226px) into a blurry hero banner
        if self.width < 500 || self.height < 300 {
            return None;
        }
        let img = image::RgbaImage::from_raw(self.width, self.height, self.rgba.clone())?;
        let target_w = self.width.min(1600);
        let target_h =
            ((u64::from(self.height) * u64::from(target_w)) / u64::from(self.width)).max(1) as u32;
        let resized = if target_w != self.width || target_h != self.height {
            image::imageops::resize(
                &img,
                target_w,
                target_h,
                image::imageops::FilterType::Lanczos3,
            )
        } else {
            img
        };
        let gray = image::imageops::grayscale(&resized);
        let contrasted = image::imageops::contrast(&gray, 16.0);
        let rgba: image::RgbaImage = image::DynamicImage::ImageLuma8(contrasted).to_rgba8();
        let (w, h) = rgba.dimensions();
        let buf =
            slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(rgba.as_raw(), w, h);
        Some(slint::Image::from_rgba8(buf))
    }

    /// Extracts a subdued, warm-charcoal ambient tint from the artwork pixels.
    /// Clamps saturation and luminance low so contrast against UI text never degrades
    /// and never flashes neon gradients behind cards or controls.
    pub fn extract_ambient_rgb(&self) -> bitchord_ui::motion::AmbientRgb {
        let total_pixels = (self.width as usize).saturating_mul(self.height as usize);
        if total_pixels == 0 || self.rgba.len() < 4 {
            return bitchord_ui::motion::AmbientRgb::DEFAULT_DARK;
        }
        let stride = (total_pixels / 256).max(1);
        let mut weighted_r = 0.0_f32;
        let mut weighted_g = 0.0_f32;
        let mut weighted_b = 0.0_f32;
        let mut weight_sum = 0.0_f32;

        for idx in (0..total_pixels).step_by(stride) {
            let off = idx * 4;
            if off + 3 >= self.rgba.len() {
                break;
            }
            let r = self.rgba[off] as f32;
            let g = self.rgba[off + 1] as f32;
            let b = self.rgba[off + 2] as f32;
            let a = self.rgba[off + 3] as f32 / 255.0;
            if a < 0.25 {
                continue;
            }
            let max_c = r.max(g).max(b);
            let min_c = r.min(g).min(b);
            let chroma = max_c - min_c;
            // Favor mid-chroma pigments while keeping weight nonzero for neutral covers.
            let weight = 0.25 + (chroma / 255.0) * 1.5;
            weighted_r += r * weight;
            weighted_g += g * weight;
            weighted_b += b * weight;
            weight_sum += weight;
        }

        if weight_sum <= 0.001 {
            return bitchord_ui::motion::AmbientRgb::DEFAULT_DARK;
        }

        let avg_r = weighted_r / weight_sum;
        let avg_g = weighted_g / weight_sum;
        let avg_b = weighted_b / weight_sum;

        // Desaturate by blending 58% toward neutral charcoal gray and scale luminance to subtle dark tint.
        let lum = 0.2126 * avg_r + 0.7152 * avg_g + 0.0722 * avg_b;
        let desat_r = avg_r * 0.42 + lum * 0.58;
        let desat_g = avg_g * 0.42 + lum * 0.58;
        let desat_b = avg_b * 0.42 + lum * 0.58;

        let target_peak = 44.0_f32;
        let current_peak = desat_r.max(desat_g).max(desat_b).max(1.0);
        let scale = (target_peak / current_peak).min(0.24);

        let clamp_u8 = |v: f32| -> u8 { v.round().clamp(16.0, 52.0) as u8 };
        bitchord_ui::motion::AmbientRgb {
            r: clamp_u8(desat_r * scale + 14.0),
            g: clamp_u8(desat_g * scale + 14.0),
            b: clamp_u8(desat_b * scale + 16.0),
        }
    }
}

/// Decodes JPEG, PNG, or WebP bytes into bounded RGBA8 pixels (at most `max_dim x max_dim`).
pub fn decode_artwork_rgba_max(bytes: &[u8], max_dim: u32) -> Result<DecodedArtwork, String> {
    if bytes.is_empty() {
        return Err("empty artwork payload".into());
    }
    if bytes.len() > MAX_ARTWORK_BYTES {
        return Err("artwork exceeds 8 MiB limit".into());
    }
    let cap = max_dim.clamp(64, MAX_ARTWORK_DIM);
    let img = image::load_from_memory(bytes).map_err(|e| format!("image decode failed: {e}"))?;
    let (w, h) = img.dimensions();
    let bounded = if w > cap || h > cap {
        img.thumbnail(cap, cap)
    } else {
        img
    };
    let rgba = bounded.to_rgba8();
    let (out_w, out_h) = rgba.dimensions();
    Ok(DecodedArtwork {
        width: out_w,
        height: out_h,
        rgba: rgba.into_raw(),
    })
}

/// Decodes JPEG, PNG, or WebP bytes into bounded RGBA8 pixels (at most `1200x1200`).
pub fn decode_artwork_rgba(bytes: &[u8]) -> Result<DecodedArtwork, String> {
    decode_artwork_rgba_max(bytes, MAX_ARTWORK_DIM)
}

#[derive(Default)]
struct DecodedImageLru {
    map: HashMap<(String, u32), DecodedArtwork>,
    order: VecDeque<(String, u32)>,
    total_bytes: usize,
}

impl DecodedImageLru {
    fn get(&mut self, key: &(String, u32)) -> Option<DecodedArtwork> {
        let val = self.map.get(key).cloned()?;
        if let Some(pos) = self.order.iter().position(|k| k == key) {
            self.order.remove(pos);
            self.order.push_back(key.clone());
        }
        Some(val)
    }

    fn insert(&mut self, key: (String, u32), val: DecodedArtwork) {
        let bytes = val.rgba.len();
        if bytes > MAX_DECODED_CACHE_BYTES {
            return;
        }
        if let Some(old) = self.map.remove(&key) {
            self.total_bytes = self.total_bytes.saturating_sub(old.rgba.len());
            if let Some(pos) = self.order.iter().position(|k| k == &key) {
                self.order.remove(pos);
            }
        }
        while self.order.len() >= MAX_DECODED_CACHE_ENTRIES
            || self.total_bytes.saturating_add(bytes) > MAX_DECODED_CACHE_BYTES
        {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            if let Some(removed) = self.map.remove(&oldest) {
                self.total_bytes = self.total_bytes.saturating_sub(removed.rgba.len());
            }
        }
        self.total_bytes = self.total_bytes.saturating_add(bytes);
        self.order.push_back(key.clone());
        self.map.insert(key, val);
    }

    fn clear(&mut self) {
        self.map.clear();
        self.order.clear();
        self.total_bytes = 0;
    }
}

/// Proxy-aware, bounded-concurrency artwork fetcher + disk/RAM cache pipeline.
#[derive(Clone)]
pub struct ArtworkPipeline {
    cache: ArtworkCache,
    decoded_lru: Arc<Mutex<DecodedImageLru>>,
    proxy_router: Arc<ProxyRouter>,
    semaphore: Arc<Semaphore>,
}

impl ArtworkPipeline {
    pub fn new(cache: ArtworkCache, proxy_router: Arc<ProxyRouter>) -> Self {
        Self {
            cache,
            decoded_lru: Arc::new(Mutex::new(DecodedImageLru::default())),
            proxy_router,
            semaphore: Arc::new(Semaphore::new(4)),
        }
    }

    /// Returns `(encoded_count, encoded_bytes, decoded_count, decoded_bytes)`.
    pub fn cache_stats(&self) -> (usize, usize, usize, usize) {
        let (enc_cnt, enc_bytes) = self.cache.mem_stats();
        let (dec_cnt, dec_bytes) = self
            .decoded_lru
            .lock()
            .map(|g| (g.map.len(), g.total_bytes))
            .unwrap_or((0, 0));
        (enc_cnt, enc_bytes, dec_cnt, dec_bytes)
    }

    /// Clears in-memory encoded and decoded artwork caches (preserves disk cache).
    pub fn clear_mem_caches(&self) {
        self.cache.clear_mem();
        if let Ok(mut g) = self.decoded_lru.lock() {
            g.clear();
        }
    }

    /// Loads artwork from cache (or local key) or fetches it over HTTP(S) via `ProxyRouter`.
    #[cfg_attr(not(test), allow(dead_code))]
    pub async fn fetch_and_decode(
        &self,
        url_or_key: &str,
        cancel: CancellationToken,
    ) -> Result<DecodedArtwork, String> {
        self.fetch_and_decode_sized(url_or_key, 544, cancel).await
    }

    pub async fn fetch_and_decode_hero(
        &self,
        url_or_key: &str,
        cancel: CancellationToken,
    ) -> Result<DecodedArtwork, String> {
        let raw_key = url_or_key.trim();
        if raw_key.is_empty() {
            return Err("empty artwork key".into());
        }
        let hero_url = if raw_key.starts_with("https://") || raw_key.starts_with("http://") {
            upgrade_hero_banner_url(raw_key)
        } else {
            raw_key.to_string()
        };
        self.fetch_and_decode_sized(&hero_url, 1600, cancel).await
    }

    /// Loads artwork upgraded to `size_px` (`1200` fullscreen, `340` cards, `226` rows),
    /// with disk caching and automatic `i.ytimg.com` resolution fallback.
    pub async fn fetch_and_decode_sized(
        &self,
        url_or_key: &str,
        size_px: u32,
        cancel: CancellationToken,
    ) -> Result<DecodedArtwork, String> {
        let raw_key = url_or_key.trim();
        if raw_key.is_empty() {
            return Err("empty artwork key".into());
        }
        if cancel.is_cancelled() {
            return Err("cancelled".into());
        }

        let target_dim = size_px.clamp(64, MAX_ARTWORK_DIM);
        let upgraded = if raw_key.starts_with("https://") || raw_key.starts_with("http://") {
            upgrade_thumbnail_url(raw_key, size_px)
        } else {
            raw_key.to_string()
        };

        let lru_key = (upgraded.clone(), target_dim);
        if let Ok(mut g) = self.decoded_lru.lock()
            && let Some(hit) = g.get(&lru_key)
        {
            return Ok(hit);
        }

        if let Some(cached_bytes) = self.cache.get_cached(&upgraded) {
            let decoded = decode_artwork_rgba_max(&cached_bytes, target_dim)?;
            if let Ok(mut g) = self.decoded_lru.lock() {
                g.insert(lru_key, decoded.clone());
            }
            return Ok(decoded);
        }
        if upgraded != raw_key
            && let Some(cached_bytes) = self.cache.get_cached(raw_key)
            && !(raw_key.contains("lh3.googleusercontent.com") || raw_key.contains("yt3.ggpht.com"))
        {
            let decoded = decode_artwork_rgba_max(&cached_bytes, target_dim)?;
            if let Ok(mut g) = self.decoded_lru.lock() {
                g.insert(lru_key, decoded.clone());
            }
            return Ok(decoded);
        }

        if !(upgraded.starts_with("https://") || upgraded.starts_with("http://")) {
            return Err("artwork key not in local cache".into());
        }

        let _permit = tokio::select! {
            _ = cancel.cancelled() => return Err("cancelled".into()),
            p = self.semaphore.acquire() => p.map_err(|_| "semaphore closed".to_string())?,
        };

        if let Some(cached_bytes) = self.cache.get_cached(&upgraded) {
            let decoded = decode_artwork_rgba_max(&cached_bytes, target_dim)?;
            if let Ok(mut g) = self.decoded_lru.lock() {
                g.insert(lru_key, decoded.clone());
            }
            return Ok(decoded);
        }

        let candidates = ytimg_fallback_urls(&upgraded);
        let mut last_err = String::from("artwork fetch failed");

        for candidate in candidates {
            if cancel.is_cancelled() {
                return Err("cancelled".into());
            }
            if let Some(cached_bytes) = self.cache.get_cached(&candidate) {
                let decoded = decode_artwork_rgba_max(&cached_bytes, target_dim)?;
                if let Ok(mut g) = self.decoded_lru.lock() {
                    g.insert(lru_key, decoded.clone());
                }
                return Ok(decoded);
            }
            let client = self
                .proxy_router
                .client_for(Some("artwork"), Some(&candidate))
                .map_err(|e| e.to_string())?;

            let resp = tokio::select! {
                _ = cancel.cancelled() => return Err("cancelled".into()),
                res = client.get(&candidate).timeout(ARTWORK_TIMEOUT).send() => {
                    match res {
                        Ok(r) => r,
                        Err(e) => {
                            last_err = format!("artwork HTTP error: {e}");
                            continue;
                        }
                    }
                }
            };

            if !resp.status().is_success() {
                last_err = format!("artwork HTTP {}", resp.status().as_u16());
                continue;
            }

            if let Some(len) = resp.content_length()
                && len as usize > MAX_ARTWORK_BYTES
            {
                return Err("artwork content-length exceeds 8 MiB".into());
            }

            let bytes = tokio::select! {
                _ = cancel.cancelled() => return Err("cancelled".into()),
                b = resp.bytes() => match b {
                    Ok(bytes) => bytes,
                    Err(e) => {
                        last_err = format!("artwork read error: {e}");
                        continue;
                    }
                }
            };

            if bytes.len() > MAX_ARTWORK_BYTES {
                return Err("artwork exceeds 8 MiB".into());
            }

            let decoded = decode_artwork_rgba_max(&bytes, target_dim)?;
            let _ = self.cache.store_bytes(&upgraded, &bytes);
            if let Ok(mut g) = self.decoded_lru.lock() {
                g.insert(lru_key, decoded.clone());
            }
            return Ok(decoded);
        }

        Err(last_err)
    }

    /// Multi-source High-Resolution Artwork Resolver:
    /// 1. Embedded artwork from local audio file (`lofty`)
    /// 2. Source / Provider artwork (upgraded to `1200px` when supported)
    /// 3. Metadata disk cache
    /// 4. Deezer public search API (`cover_xl` 1000x1000)
    /// 5. iTunes public search API (`1000x1000bb`)
    /// 6. MusicBrainz + Cover Art Archive (`front-1200`)
    pub async fn resolve_high_res(
        &self,
        query: &ArtworkMetadataQuery,
        min_target_px: u32,
        cancel: CancellationToken,
    ) -> Result<ArtworkResolution, String> {
        if cancel.is_cancelled() {
            return Err("cancelled".into());
        }

        // 1. Embedded artwork from local music files
        if let Some(ref path) = query.local_audio_path
            && let Some(decoded) = extract_embedded_artwork(path)
        {
            let is_hr = decoded.width >= 500 && decoded.height >= 500;
            return Ok(ArtworkResolution {
                decoded,
                source_name: "Embedded".to_string(),
                is_high_res: is_hr,
            });
        }

        let mut low_res_fallback: Option<ArtworkResolution> = None;

        // 2. Source / Provider artwork (upgraded to 1200px)
        if let Some(ref url) = query.source_url
            && !url.trim().is_empty()
            && let Ok(decoded) = self
                .fetch_and_decode_sized(url, min_target_px.max(1000), cancel.clone())
                .await
        {
            let is_hr = decoded.width >= 500 && decoded.height >= 500;
            let res = ArtworkResolution {
                decoded,
                source_name: "Provider".to_string(),
                is_high_res: is_hr,
            };
            if is_hr {
                return Ok(res);
            }
            low_res_fallback = Some(res);
        }

        if cancel.is_cancelled() {
            return Err("cancelled".into());
        }

        let norm_title = normalize_title(&query.title);
        let norm_artist = primary_artist(&query.artist);
        if norm_title.is_empty() || norm_artist.is_empty() {
            return low_res_fallback.ok_or_else(|| "no artwork available".into());
        }

        let meta_key = artwork_meta_key(&norm_artist, query.album.as_deref(), &norm_title);
        if let Some(cached_bytes) = self.cache.get_cached(&meta_key)
            && let Ok(decoded) = decode_artwork_rgba(&cached_bytes)
        {
            let is_hr = decoded.width >= 500 && decoded.height >= 500;
            return Ok(ArtworkResolution {
                decoded,
                source_name: "Cache".to_string(),
                is_high_res: is_hr,
            });
        }

        // 3. Deezer API (`cover_xl`)
        if let Some(url) = self
            .lookup_deezer(&norm_artist, &norm_title, query.album.as_deref(), &cancel)
            .await
            && let Ok((decoded, raw)) = self.fetch_raw_and_decode(&url, &cancel).await
        {
            let _ = self.cache.store_bytes(&meta_key, &raw);
            let is_hr = decoded.width >= 500 && decoded.height >= 500;
            return Ok(ArtworkResolution {
                decoded,
                source_name: "Deezer".to_string(),
                is_high_res: is_hr,
            });
        }

        // 4. iTunes Search API (`1000x1000bb`)
        if let Some(url) = self
            .lookup_itunes(&norm_artist, &norm_title, query.album.as_deref(), &cancel)
            .await
            && let Ok((decoded, raw)) = self.fetch_raw_and_decode(&url, &cancel).await
        {
            let _ = self.cache.store_bytes(&meta_key, &raw);
            let is_hr = decoded.width >= 500 && decoded.height >= 500;
            return Ok(ArtworkResolution {
                decoded,
                source_name: "iTunes".to_string(),
                is_high_res: is_hr,
            });
        }

        // 5. MusicBrainz + Cover Art Archive
        if let Some(url) = self
            .lookup_cover_art_archive(
                &norm_artist,
                query.album.as_deref().unwrap_or(&norm_title),
                &cancel,
            )
            .await
            && let Ok((decoded, raw)) = self.fetch_raw_and_decode(&url, &cancel).await
        {
            let _ = self.cache.store_bytes(&meta_key, &raw);
            let is_hr = decoded.width >= 500 && decoded.height >= 500;
            return Ok(ArtworkResolution {
                decoded,
                source_name: "CoverArtArchive".to_string(),
                is_high_res: is_hr,
            });
        }

        low_res_fallback.ok_or_else(|| "no artwork found across providers".into())
    }

    async fn fetch_raw_and_decode(
        &self,
        url: &str,
        cancel: &CancellationToken,
    ) -> Result<(DecodedArtwork, Vec<u8>), String> {
        let client = self
            .proxy_router
            .client_for(Some("artwork"), Some(url))
            .map_err(|e| e.to_string())?;
        let resp = tokio::select! {
            _ = cancel.cancelled() => return Err("cancelled".into()),
            r = client.get(url).timeout(ARTWORK_TIMEOUT).send() => r.map_err(|e| e.to_string())?,
        };
        if !resp.status().is_success() {
            return Err(format!("HTTP {}", resp.status().as_u16()));
        }
        let bytes = resp.bytes().await.map_err(|e| e.to_string())?.to_vec();
        let decoded = decode_artwork_rgba(&bytes)?;
        Ok((decoded, bytes))
    }

    async fn lookup_deezer(
        &self,
        artist: &str,
        title: &str,
        album: Option<&str>,
        cancel: &CancellationToken,
    ) -> Option<String> {
        #[derive(Deserialize)]
        struct DzResp {
            #[serde(default)]
            data: Vec<DzTrack>,
        }
        #[derive(Deserialize)]
        struct DzTrack {
            #[serde(default)]
            title: String,
            artist: Option<DzArtist>,
            album: Option<DzAlbum>,
        }
        #[derive(Deserialize)]
        struct DzArtist {
            #[serde(default)]
            name: String,
        }
        #[derive(Deserialize)]
        struct DzAlbum {
            #[serde(default)]
            title: String,
            cover_xl: Option<String>,
            cover_big: Option<String>,
        }

        let mut url = url::Url::parse("https://api.deezer.com/search").ok()?;
        let q = format!("artist:\"{artist}\" track:\"{title}\"");
        url.query_pairs_mut()
            .append_pair("q", &q)
            .append_pair("limit", "5");

        let client = self
            .proxy_router
            .client_for(Some("artwork"), Some(url.as_str()))
            .ok()?;
        let resp = tokio::select! {
            _ = cancel.cancelled() => return None,
            r = client.get(url).timeout(Duration::from_secs(4)).send() => r.ok()?,
        };
        if !resp.status().is_success() {
            return None;
        }
        let parsed: DzResp = resp.json().await.ok()?;
        for item in parsed.data {
            let cand_artist = item.artist.as_ref().map(|a| a.name.as_str()).unwrap_or("");
            let cand_album = item.album.as_ref().map(|a| a.title.as_str());
            if metadata_matches(artist, title, album, cand_artist, &item.title, cand_album)
                && let Some(alb) = item.album
                && let Some(cov) = alb.cover_xl.or(alb.cover_big)
                && !cov.trim().is_empty()
            {
                return Some(cov);
            }
        }
        None
    }

    async fn lookup_itunes(
        &self,
        artist: &str,
        title: &str,
        album: Option<&str>,
        cancel: &CancellationToken,
    ) -> Option<String> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct ItResp {
            #[serde(default)]
            results: Vec<ItItem>,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct ItItem {
            #[serde(default)]
            artist_name: String,
            #[serde(default)]
            track_name: String,
            collection_name: Option<String>,
            artwork_url100: Option<String>,
        }

        let mut url = url::Url::parse("https://itunes.apple.com/search").ok()?;
        let term = format!("{artist} {title}");
        url.query_pairs_mut()
            .append_pair("term", &term)
            .append_pair("entity", "song")
            .append_pair("limit", "5");

        let client = self
            .proxy_router
            .client_for(Some("artwork"), Some(url.as_str()))
            .ok()?;
        let resp = tokio::select! {
            _ = cancel.cancelled() => return None,
            r = client.get(url).timeout(Duration::from_secs(4)).send() => r.ok()?,
        };
        if !resp.status().is_success() {
            return None;
        }
        let parsed: ItResp = resp.json().await.ok()?;
        for item in parsed.results {
            if metadata_matches(
                artist,
                title,
                album,
                &item.artist_name,
                &item.track_name,
                item.collection_name.as_deref(),
            ) && let Some(raw_url) = item.artwork_url100
            {
                return Some(upgrade_itunes_artwork_url(&raw_url));
            }
        }
        None
    }

    async fn lookup_cover_art_archive(
        &self,
        artist: &str,
        release_title: &str,
        cancel: &CancellationToken,
    ) -> Option<String> {
        #[derive(Deserialize)]
        #[serde(rename_all = "kebab-case")]
        struct MbResp {
            #[serde(default)]
            release_groups: Vec<MbRg>,
        }
        #[derive(Deserialize)]
        struct MbRg {
            id: String,
            #[serde(default)]
            title: String,
            #[serde(default, rename = "artist-credit")]
            artist_credit: Vec<MbAc>,
        }
        #[derive(Deserialize)]
        struct MbAc {
            #[serde(default)]
            name: String,
        }

        let mut url = url::Url::parse("https://musicbrainz.org/ws/2/release-group/").ok()?;
        let q = format!("artist:\"{artist}\" AND releasegroup:\"{release_title}\"");
        url.query_pairs_mut()
            .append_pair("query", &q)
            .append_pair("fmt", "json")
            .append_pair("limit", "3");

        let client = self
            .proxy_router
            .client_for(Some("artwork"), Some(url.as_str()))
            .ok()?;
        let resp = tokio::select! {
            _ = cancel.cancelled() => return None,
            r = client.get(url).header("User-Agent", "RustCord/0.1.0 (https://github.com/kushagrasinghx/BitChord)").timeout(Duration::from_secs(4)).send() => r.ok()?,
        };
        if !resp.status().is_success() {
            return None;
        }
        let parsed: MbResp = resp.json().await.ok()?;
        for rg in parsed.release_groups {
            let ac_name = rg
                .artist_credit
                .first()
                .map(|a| a.name.as_str())
                .unwrap_or("");
            if metadata_matches(artist, release_title, None, ac_name, &rg.title, None) {
                return Some(format!(
                    "https://coverartarchive.org/release-group/{}/front-1200",
                    rg.id
                ));
            }
        }
        None
    }
}

#[derive(Debug, Clone, Default)]
pub struct ArtworkMetadataQuery {
    pub title: String,
    pub artist: String,
    pub album: Option<String>,
    pub source_url: Option<String>,
    pub local_audio_path: Option<PathBuf>,
}

#[derive(Debug, Clone)]
pub struct ArtworkResolution {
    pub decoded: DecodedArtwork,
    pub source_name: String,
    pub is_high_res: bool,
}

pub fn extract_embedded_artwork(path: &Path) -> Option<DecodedArtwork> {
    let tagged = Probe::open(path).ok()?.read().ok()?;
    let tag = tagged.primary_tag().or_else(|| tagged.first_tag())?;
    let pic = tag
        .pictures()
        .iter()
        .find(|p| p.pic_type() == PictureType::CoverFront)
        .or_else(|| tag.pictures().first())?;
    decode_artwork_rgba(pic.data()).ok()
}

pub fn upgrade_itunes_artwork_url(url: &str) -> String {
    url.replace("100x100bb", "1000x1000bb")
        .replace("60x60bb", "1000x1000bb")
}

pub fn metadata_matches(
    target_artist: &str,
    target_title: &str,
    _target_album: Option<&str>,
    cand_artist: &str,
    cand_title: &str,
    _cand_album: Option<&str>,
) -> bool {
    let ta = normalize_artist(target_artist).to_ascii_lowercase();
    let ca = normalize_artist(cand_artist).to_ascii_lowercase();
    let tt = normalize_title(target_title).to_ascii_lowercase();
    let ct = normalize_title(cand_title).to_ascii_lowercase();
    if ta.is_empty() || ca.is_empty() || tt.is_empty() || ct.is_empty() {
        return false;
    }
    let artist_ok = ca.contains(&ta) || ta.contains(&ca);
    let title_ok = ct.contains(&tt) || tt.contains(&ct);
    artist_ok && title_ok
}

fn artwork_meta_key(artist: &str, album: Option<&str>, title: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(artist.to_ascii_lowercase().as_bytes());
    hasher.update(b"|");
    hasher.update(album.unwrap_or("").to_ascii_lowercase().as_bytes());
    hasher.update(b"|");
    hasher.update(title.to_ascii_lowercase().as_bytes());
    let digest = hasher.finalize();
    let hex: String = digest.iter().take(16).map(|b| format!("{b:02x}")).collect();
    format!("art_meta_{hex}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageBuffer, ImageFormat, Rgba};
    use std::io::Cursor;

    fn encode_test_image(format: ImageFormat) -> Vec<u8> {
        let img: ImageBuffer<Rgba<u8>, Vec<u8>> =
            ImageBuffer::from_pixel(16, 16, Rgba([220, 40, 60, 255]));
        let mut out = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut out, format)
            .expect("encode test image");
        out.into_inner()
    }

    #[test]
    fn decodes_png_jpeg_and_webp_and_rejects_invalid_bytes() {
        for fmt in [ImageFormat::Png, ImageFormat::Jpeg, ImageFormat::WebP] {
            let encoded = encode_test_image(fmt);
            let decoded = decode_artwork_rgba(&encoded).expect("decode image");
            assert_eq!(decoded.width, 16);
            assert_eq!(decoded.height, 16);
            assert_eq!(decoded.rgba.len(), 16 * 16 * 4);
        }
        assert!(decode_artwork_rgba(b"<html>not an image</html>").is_err());
        assert!(decode_artwork_rgba(b"").is_err());
    }

    #[tokio::test]
    async fn artwork_pipeline_serves_cached_entry_without_network() {
        let dir = std::env::temp_dir().join("bitchord_artwork_pipeline_test");
        let _ = std::fs::remove_dir_all(&dir);
        let cache = ArtworkCache::new(dir.clone());
        let png = encode_test_image(ImageFormat::Png);
        cache
            .store_bytes("https://img.example.com/cover.png", &png)
            .expect("store cached");

        let pipeline = ArtworkPipeline::new(cache, Arc::new(ProxyRouter::default()));
        let decoded = pipeline
            .fetch_and_decode(
                "https://img.example.com/cover.png",
                CancellationToken::new(),
            )
            .await
            .expect("served from cache");
        assert_eq!(decoded.width, 16);
        assert_eq!(decoded.height, 16);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn extract_ambient_rgb_stays_in_subdued_charcoal_range() {
        let img: ImageBuffer<Rgba<u8>, Vec<u8>> =
            ImageBuffer::from_pixel(32, 32, Rgba([255, 40, 220, 255]));
        let decoded = DecodedArtwork {
            width: 32,
            height: 32,
            rgba: img.into_raw(),
        };
        let ambient = decoded.extract_ambient_rgb();
        assert!(ambient.r >= 16 && ambient.r <= 52);
        assert!(ambient.g >= 16 && ambient.g <= 52);
        assert!(ambient.b >= 16 && ambient.b <= 52);
    }

    #[test]
    fn blurred_ambient_image_builds_dark_burgundy_backdrop() {
        let img: ImageBuffer<Rgba<u8>, Vec<u8>> =
            ImageBuffer::from_pixel(32, 32, Rgba([60, 140, 255, 255]));
        let decoded = DecodedArtwork {
            width: 32,
            height: 32,
            rgba: img.into_raw(),
        };
        let ambient_img = decoded.to_blurred_ambient_image();
        assert_eq!(
            (ambient_img.size().width, ambient_img.size().height),
            (64, 64)
        );
    }

    #[test]
    fn grayscale_hero_image_converts_color_to_neutral_gray() {
        let small: ImageBuffer<Rgba<u8>, Vec<u8>> =
            ImageBuffer::from_pixel(16, 16, Rgba([220, 40, 80, 255]));
        let small_decoded = DecodedArtwork {
            width: 16,
            height: 16,
            rgba: small.into_raw(),
        };
        assert!(small_decoded.to_grayscale_hero_image().is_none());

        let img: ImageBuffer<Rgba<u8>, Vec<u8>> =
            ImageBuffer::from_pixel(640, 360, Rgba([220, 40, 80, 255]));
        let decoded = DecodedArtwork {
            width: 640,
            height: 360,
            rgba: img.into_raw(),
        };
        let hero_img = decoded.to_grayscale_hero_image().expect("HD hero image");
        assert_eq!((hero_img.size().width, hero_img.size().height), (640, 360));
        let buf = hero_img.to_rgba8().expect("rgba8");
        let px = buf.as_slice();
        assert_eq!(px[0], px[1]);
        assert_eq!(px[1], px[2]);
    }

    #[test]
    fn metadata_matching_and_itunes_upgrade_reject_unrelated_releases() {
        assert!(metadata_matches(
            "The Weeknd",
            "Blinding Lights (Official Video)",
            Some("After Hours"),
            "The Weeknd",
            "Blinding Lights",
            Some("After Hours (Deluxe)"),
        ));
        assert!(!metadata_matches(
            "The Weeknd",
            "Blinding Lights",
            None,
            "Random Cover Band",
            "Blinding Lights",
            None,
        ));
        assert_eq!(
            upgrade_itunes_artwork_url("https://is1-ssl.mzstatic.com/image/thumb/100x100bb.jpg"),
            "https://is1-ssl.mzstatic.com/image/thumb/1000x1000bb.jpg"
        );
    }

    #[tokio::test]
    async fn resolve_high_res_uses_metadata_cache_and_never_fabricates_hires() {
        let dir = std::env::temp_dir().join("bitchord_hires_art_test");
        let _ = std::fs::remove_dir_all(&dir);
        let cache = ArtworkCache::new(dir.clone());
        let png = encode_test_image(ImageFormat::Png); // 16x16 small image
        let key = artwork_meta_key("artist", Some("album"), "song");
        cache.store_bytes(&key, &png).expect("store cached");

        let pipeline = ArtworkPipeline::new(cache, Arc::new(ProxyRouter::default()));
        let res = pipeline
            .resolve_high_res(
                &ArtworkMetadataQuery {
                    title: "Song".into(),
                    artist: "Artist".into(),
                    album: Some("Album".into()),
                    source_url: None,
                    local_audio_path: None,
                },
                1000,
                CancellationToken::new(),
            )
            .await
            .expect("cache hit");
        assert_eq!(res.source_name, "Cache");
        // 16x16 must never be marked high-res
        assert!(!res.is_high_res);

        let missing = pipeline
            .resolve_high_res(
                &ArtworkMetadataQuery::default(),
                1000,
                CancellationToken::new(),
            )
            .await;
        assert!(missing.is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
