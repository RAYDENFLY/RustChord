use std::path::PathBuf;

use bitchord_library::{
    ArtworkCache, LocalLibrarySource, LyricsFormat, export_m3u8, parse_lrc, parse_m3u, parse_ttml,
    scan_folders,
};
use bitchord_storage::{LibraryDatabase, TrackSort};
use bitchord_streaming::{MusicSource, StreamRequest, StreamTarget};
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn local_scanner_incremental_rescan_and_music_source_resolution() {
    let fixtures_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("audio-engine")
        .join("tests")
        .join("fixtures");
    let folder = fixtures_dir.to_string_lossy().to_string();

    let db = LibraryDatabase::open_in_memory().unwrap();
    let art_dir = std::env::temp_dir().join(format!("bitchord-art-{}", std::process::id()));
    let art = ArtworkCache::new(art_dir.clone());

    let sum1 = scan_folders(
        &db,
        Some(&art),
        std::slice::from_ref(&folder),
        &CancellationToken::new(),
        |_| {},
    );
    assert!(!sum1.cancelled);
    assert!(sum1.scanned_files >= 7);
    assert_eq!(sum1.updated_files, sum1.scanned_files);

    // Incremental re-scan skips unchanged files
    let sum2 = scan_folders(
        &db,
        Some(&art),
        &[folder],
        &CancellationToken::new(),
        |_| {},
    );
    assert_eq!(sum2.updated_files, 0);
    assert_eq!(sum2.skipped_unchanged, sum1.scanned_files);

    let src = LocalLibrarySource::new(db.clone());
    let found = src
        .search(
            "sine_24bit_192000",
            &StreamRequest::default(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(found.len(), 1);
    let resolved = src
        .resolve_stream(
            &found[0],
            &StreamRequest::default(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(matches!(resolved.target, StreamTarget::LocalPath(_)));

    let all = db.query_tracks("", TrackSort::TitleAsc, 50, 0).unwrap();
    let m3u = export_m3u8(&all);
    let parsed = parse_m3u(&m3u);
    assert_eq!(parsed.len(), all.len());

    let _ = std::fs::remove_dir_all(art_dir);
}

#[test]
fn lyrics_lrc_enhanced_lrc_ttml_and_plain() {
    let lrc = "[00:05.00]First line\n[00:12.50]<00:12.50>Second <00:13.00>line";
    let doc = parse_lrc(lrc);
    assert_eq!(doc.format, LyricsFormat::EnhancedLrc);
    assert!(doc.synced);
    assert_eq!(doc.active_line_index(4.0), None);
    assert_eq!(doc.active_line_index(6.0), Some(0));
    assert_eq!(doc.active_line_index(13.0), Some(1));
    assert_eq!(doc.lines[1].text, "Second line");

    let ttml = r#"<tt><body><div><p begin="00:03.00">Hello</p><p begin="00:08.50">World</p></div></body></tt>"#;
    let ttml_doc = parse_ttml(ttml);
    assert_eq!(ttml_doc.format, LyricsFormat::Ttml);
    assert_eq!(ttml_doc.active_line_index(9.0), Some(1));
}
