use std::sync::Arc;

use bitchord_lyrics::{LyricsDiskCache, LyricsLookupOutcome, LyricsQuery, LyricsService};
use bitchord_settings::LyricsSettings;
use bitchord_streaming::ProxyRouter;
use bitchord_streaming::youtube::{InnertubeAuthState, InnertubeClient};
use tokio_util::sync::CancellationToken;

#[tokio::test]
#[ignore = "live network test across 5 real songs"]
async fn live_5_songs_lyrics_resolution() {
    let dir = std::env::temp_dir().join("bitchord_live_5songs_lyrics");
    let _ = std::fs::remove_dir_all(&dir);
    let cache = LyricsDiskCache::new(dir.clone());
    let proxy = Arc::new(ProxyRouter::default());
    let yt = Arc::new(InnertubeClient::new(
        Arc::clone(&proxy),
        Arc::new(InnertubeAuthState::default()),
    ));
    let service = LyricsService::new(cache, proxy, yt);
    let settings = LyricsSettings::default();

    let songs = [
        ("Inggris", "Blinding Lights", "The Weeknd", Some(200)),
        ("Indonesia", "Hati-Hati di Jalan", "Tulus", Some(242)),
        ("Jepang", "Lemon", "Kenshi Yonezu", Some(255)),
        ("Instrumental", "Clair de Lune", "Claude Debussy", Some(300)),
        (
            "Remix",
            "Summertime Sadness (Cedric Gervais Remix)",
            "Lana Del Rey",
            Some(214),
        ),
    ];

    for (label, title, artist, dur) in songs {
        let q = LyricsQuery {
            title: title.to_string(),
            artist: artist.to_string(),
            album: None,
            duration_secs: dur,
            video_id: None,
            local_audio_path: None,
        };
        let out = service
            .lookup(&q, &settings, true, CancellationToken::new())
            .await;
        match out {
            LyricsLookupOutcome::Found(res) => {
                println!(
                    "[{label}] {title} - {artist} => source={} synced={} instrumental={} lines={}",
                    res.source_name,
                    res.parsed.synced,
                    res.instrumental,
                    res.parsed.lines.len()
                );
            }
            LyricsLookupOutcome::NotFound => {
                println!("[{label}] {title} - {artist} => NotFound");
            }
            LyricsLookupOutcome::Cancelled => {
                println!("[{label}] {title} - {artist} => Cancelled");
            }
        }
    }

    let _ = std::fs::remove_dir_all(&dir);
}
