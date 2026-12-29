use std::sync::Arc;

use bitchord_settings::ProxySettings;
use bitchord_streaming::addon::{AddonClient, AddonConfig, AddonProvider};
use bitchord_streaming::{MusicSource, ProxyRouter, StreamRequest};
use tokio_util::sync::CancellationToken;

#[tokio::test]
#[ignore = "live addon probe"]
async fn probe_user_addons() {
    let urls = [
        "https://bitchord.confih.tech/",
        "https://bitchord.jepa.my.id/k/skStKaKHKPm5EAgzTEUNqBr",
    ];

    for raw_url in urls {
        println!("\n============================================================");
        println!("PROBE ADDON: {raw_url}");
        let cfg = AddonConfig {
            id: raw_url.to_string(),
            raw_url: raw_url.to_string(),
            picked_quality: None,
            enabled: true,
        };
        let proxy = Arc::new(ProxyRouter::new(ProxySettings::default()));
        let client =
            match AddonClient::with_proxy_router(cfg, proxy, env!("CARGO_PKG_VERSION"), None) {
                Ok(c) => Arc::new(c),
                Err(e) => {
                    println!("  CLIENT INIT ERROR: {e}");
                    continue;
                }
            };

        let cancel = CancellationToken::new();
        match client.discover_manifest(cancel.clone()).await {
            Ok(manifest) => {
                println!(
                    "  MANIFEST OK: id='{}' name='{}' version='{}' auth={} quality_opts={:?}",
                    manifest.id,
                    manifest.name,
                    manifest.version,
                    manifest.bitchord_auth,
                    manifest
                        .quality_options()
                        .iter()
                        .map(|o| format!("{}:{}", o.label, o.value))
                        .collect::<Vec<_>>()
                );
                println!("  DESCRIPTION: {}", manifest.description);
            }
            Err(e) => {
                println!("  MANIFEST ERROR: {e}");
            }
        }

        let req = StreamRequest::default();
        let provider = AddonProvider::new(Arc::clone(&client), env!("CARGO_PKG_VERSION"));
        let src: &dyn MusicSource = &provider;
        match src.search("lofi", &req, cancel.clone()).await {
            Ok(tracks) => {
                println!("  SEARCH('lofi') OK: {} tracks", tracks.len());
                for (i, t) in tracks.iter().take(3).enumerate() {
                    println!(
                        "    [{i}] id='{}' title='{}' artist='{}' duration={:?}s",
                        t.track_id, t.title, t.artist, t.duration_secs
                    );
                }
                for (idx, tr) in tracks.iter().take(3).enumerate() {
                    match src.resolve_stream(tr, &req, cancel.clone()).await {
                        Ok(resolved) => {
                            println!(
                                "  RESOLVE[{idx}] OK: codec={:?} bitrate={:?}kbps sr={:?}Hz bits={:?} target={:?}",
                                resolved.metadata.codec,
                                resolved.metadata.bitrate_kbps,
                                resolved.metadata.sample_rate_hz,
                                resolved.metadata.bit_depth,
                                resolved.target
                            );
                            break;
                        }
                        Err(e) => {
                            println!("  RESOLVE[{idx}] ERROR: {e}");
                        }
                    }
                }
            }
            Err(e) => {
                println!("  SEARCH('lofi') ERROR: {e}");
            }
        }
    }
}
