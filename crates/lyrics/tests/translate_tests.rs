use bitchord_lyrics::{
    LyricsTranslator, SUPPORTED_TRANSLATION_LANGUAGES, language_label_for_code, next_language_code,
};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

#[tokio::test]
async fn translator_batches_skips_instrumental_and_caches_to_disk() {
    let server = MockServer::start().await;
    let body = serde_json::json!([
        [
            [
                "Langkah pelan di jalan\n",
                "Slow steps on the street\n",
                null,
                null,
                1
            ],
            ["Cahaya malam menyapa", "Night lights greet", null, null, 1]
        ],
        null,
        "en"
    ]);
    Mock::given(method("POST"))
        .and(path("/translate_a/single"))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .expect(1) // Second call MUST hit disk cache without touching HTTP!
        .mount(&server)
        .await;

    let tmp = std::env::temp_dir().join(format!(
        "rustcord_tr_test_{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let translator = LyricsTranslator::with_endpoint(
        tmp.clone(),
        format!("{}/translate_a/single", server.uri()),
    );
    let lines = vec![
        "Slow steps on the street".to_string(),
        "...".to_string(),
        "Night lights greet".to_string(),
    ];

    let res1 = translator.translate_lines(&lines, "id").await.unwrap();
    assert!(!res1.from_cache);
    assert_eq!(res1.detected_source_lang.as_deref(), Some("en"));
    assert_eq!(
        res1.lines,
        vec!["Langkah pelan di jalan", "", "Cahaya malam menyapa"]
    );

    let res2 = translator.translate_lines(&lines, "id").await.unwrap();
    assert!(res2.from_cache);
    assert_eq!(res2.lines, res1.lines);

    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn translator_falls_back_on_http_429_and_sets_cooldown_when_exhausted() {
    let primary = MockServer::start().await;
    let fallback = MockServer::start().await;

    Mock::given(method("POST"))
        .and(path("/translate_a/single"))
        .respond_with(ResponseTemplate::new(429))
        .mount(&primary)
        .await;

    let fb_body = serde_json::json!({
        "src": "en",
        "sentences": [
            { "trans": "Baris satu\nBaris dua\nBaris tiga" }
        ]
    });
    Mock::given(method("POST"))
        .and(path("/translate_a/single"))
        .respond_with(ResponseTemplate::new(200).set_body_json(fb_body))
        .expect(1)
        .mount(&fallback)
        .await;

    let tmp = std::env::temp_dir().join(format!(
        "rustcord_tr_429_{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let translator = LyricsTranslator::with_endpoint_chain(
        tmp.clone(),
        vec![
            format!("{}/translate_a/single", primary.uri()),
            format!("{}/translate_a/single", fallback.uri()),
        ],
    );

    let lines = vec![
        "Line one".to_string(),
        "Line two".to_string(),
        "Line three".to_string(),
    ];
    let res = translator.translate_lines(&lines, "id").await.unwrap();
    assert_eq!(res.detected_source_lang.as_deref(), Some("en"));
    assert_eq!(res.lines, vec!["Baris satu", "Baris dua", "Baris tiga"]);

    // Exhausted 429 chain should return HTTP 429 error and activate cooldown
    let err_translator = LyricsTranslator::with_endpoint(
        tmp.join("cooldown"),
        format!("{}/translate_a/single", primary.uri()),
    );
    let err = err_translator
        .translate_lines(&lines, "ja")
        .await
        .unwrap_err();
    assert!(err.contains("429"), "expected 429 error, got: {err}");
    let cooldown_err = err_translator
        .translate_lines(&lines, "ko")
        .await
        .unwrap_err();
    assert!(
        cooldown_err.contains("cooldown"),
        "expected cooldown error, got: {cooldown_err}"
    );

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn language_list_and_cycling_cover_multi_languages() {
    assert!(SUPPORTED_TRANSLATION_LANGUAGES.len() >= 10);
    assert_eq!(language_label_for_code("id"), "Indonesia");
    assert_eq!(language_label_for_code("ja"), "Jepang (日本語)");
    assert_eq!(next_language_code("id"), "en");
    assert_eq!(next_language_code("en"), "ja");
}
