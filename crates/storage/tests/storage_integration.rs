use bitchord_storage::{LibraryDatabase, PlaybackSessionState, StoredTrack, TrackSort};

fn sample_track(key: &str, title: &str, artist: &str, album: &str) -> StoredTrack {
    StoredTrack {
        id: 0,
        track_key: key.to_string(),
        source_id: "local".to_string(),
        source_kind: "local".to_string(),
        external_id: key.to_string(),
        file_path: Some(format!("C:\\Music\\{key}.flac")),
        file_mtime_secs: Some(1_700_000_000),
        title: title.to_string(),
        artist: artist.to_string(),
        album: album.to_string(),
        album_artist: Some(artist.to_string()),
        track_number: Some(1),
        disc_number: Some(1),
        year: Some(2024),
        genre: Some("Electronic".to_string()),
        duration_secs: Some(240),
        codec: Some("flac".to_string()),
        bitrate_kbps: Some(950),
        sample_rate_hz: Some(96_000),
        bit_depth: Some(24),
        artwork_key: None,
        play_count: 0,
        date_added_secs: 1_700_000_100,
        last_played_secs: None,
    }
}

#[test]
fn database_migrations_playlists_favorites_scrobbles_and_session() {
    let db = LibraryDatabase::open_in_memory().unwrap();
    db.add_library_folder("C:\\Music").unwrap();
    assert_eq!(db.list_library_folders().unwrap(), vec!["C:\\Music"]);

    db.upsert_track(&sample_track("local:1", "Track One", "Artist A", "Album X"))
        .unwrap();
    db.upsert_track(&sample_track("local:2", "Track Two", "Artist B", "Album Y"))
        .unwrap();
    assert_eq!(db.count_tracks().unwrap(), 2);

    let sorted = db.query_tracks("", TrackSort::TitleAsc, 10, 0).unwrap();
    assert_eq!(sorted[0].title, "Track One");
    assert_eq!(db.query_albums(10, 0).unwrap().len(), 2);
    assert_eq!(db.query_artists(10, 0).unwrap().len(), 2);

    assert!(db.toggle_favorite("local:1").unwrap());
    assert!(db.is_favorite("local:1").unwrap());
    assert_eq!(db.query_favorites(10, 0).unwrap().len(), 1);

    db.record_play("local:1", 1_700_001_000).unwrap();
    assert_eq!(
        db.get_track_by_key("local:1").unwrap().unwrap().play_count,
        1
    );
    assert_eq!(db.query_recently_played(10).unwrap().len(), 1);

    let pid = db.create_playlist("Hi-Res Favs").unwrap();
    db.add_track_to_playlist(pid, "local:1").unwrap();
    db.add_track_to_playlist(pid, "local:2").unwrap();
    assert_eq!(db.get_playlist_tracks(pid).unwrap().len(), 2);
    let pid2 = db.duplicate_playlist(pid, "Hi-Res Copy").unwrap();
    assert_eq!(db.get_playlist_tracks(pid2).unwrap().len(), 2);
    db.remove_track_from_playlist(pid, 0).unwrap();
    assert_eq!(db.get_playlist_tracks(pid).unwrap().len(), 1);

    db.enqueue_scrobble(
        "lastfm",
        "local:1",
        "Track One",
        "Artist A",
        "Album X",
        Some(240),
        1_700_001_000,
    )
    .unwrap();
    let pending = db.pending_scrobbles("lastfm", 10).unwrap();
    assert_eq!(pending.len(), 1);
    db.mark_scrobble_sent(pending[0].id).unwrap();
    assert!(db.pending_scrobbles("lastfm", 10).unwrap().is_empty());

    let sess = PlaybackSessionState {
        track_key: Some("local:1".into()),
        position_secs: 42.5,
        queue_keys: vec!["local:1".into(), "local:2".into()],
        queue_cursor: Some(0),
        updated_at_secs: 1_700_001_005,
    };
    db.save_playback_session(&sess).unwrap();
    assert_eq!(
        db.load_playback_session().unwrap().unwrap().position_secs,
        42.5
    );
}
