use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use prismclip::core::detector::classify_text;
use prismclip::core::model::{ClipItem, ClipKind, SourceContext};
use prismclip::core::qoi::{decode_qoi_to_bgra, encode_bgra_to_qoi};
use prismclip::core::search::SearchEngine;
use prismclip::core::storage::ClipStore;
use prismclip::core::transform::{available_transforms, eval_inline_query};
use prismclip::ui::popup::{
    LIST_LEFT, LIST_RIGHT, POPUP_LOGICAL_W, POPUP_PREVIEW_W, SEARCH_BOX_DIP, SEARCH_EDIT_DIP,
};
use prismclip::ui::theme::{current_palette, system_accent_color};
use prismclip::win32::preview::{
    encode_bgra_to_png_bytes, extract_file_thumbnail_sync_for_test, format_bytes, format_duration_100ns, is_network_path,
    AudioPreviewPlayer, FilePreviewKind,
};

#[test]
fn test_wal_persistence_and_secret_ram_only() {
    let ts = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let dir = std::env::temp_dir().join(format!("prismclip_v04_wal_{ts}"));
    {
        let mut store = ClipStore::open(&dir).unwrap();
        let id1 = store.add_text("Hello PrismClip v0.4".into(), SourceContext::default()).unwrap();
        assert!(id1.is_some());
        // Secret (OpenAI-style key) must stay RAM-only and never hit WAL
        let _ = store.add_text("sk-1234567890abcdefghijklmnopqrstuvwxyz1234".into(), SourceContext::default()).unwrap();
        assert_eq!(store.items().len(), 2);
    }
    {
        let store = ClipStore::open(&dir).unwrap();
        assert_eq!(store.items().len(), 1, "Secret must NOT be persisted in WAL!");
        assert_eq!(store.items()[0].text, "Hello PrismClip v0.4");
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn test_search_romaji_migemo_and_transforms() {
    let ts = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let dir = std::env::temp_dir().join(format!("prismclip_v04_search_{ts}"));
    let mut store = ClipStore::open(&dir).unwrap();
    store.add_text("https://example.com/item?utm_source=x&id=42".into(), SourceContext::default()).unwrap();
    store.add_text("会議の議事録まとめ".into(), SourceContext::default()).unwrap();

    let mut engine = SearchEngine::new();
    engine.rebuild(store.items());
    let now = ClipItem::now_secs();

    let hits = engine.search("kaigi", None, "", now, 10);
    assert!(!hits.is_empty(), "Romaji 'kaigi' should match '会議の議事録まとめ'");

    let url_item = &store.items()[0];
    assert_eq!(url_item.kind, ClipKind::Url);
    let transforms = available_transforms(url_item);
    assert!(!transforms.is_empty());

    let calc = eval_inline_query("= 12 * 34", now).unwrap();
    assert_eq!(calc.paste_value, "408");

    let det = classify_text("sk-1234567890abcdefghijklmnopqrstuvwxyz1234");
    assert_eq!(det.kind, ClipKind::Secret);

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn test_qoi_roundtrip() {
    let bgra = vec![10, 20, 30, 255, 40, 50, 60, 255, 70, 80, 90, 255, 100, 110, 120, 255];
    let qoi = encode_bgra_to_qoi(&bgra, 2, 2);
    let (w, h, dec) = decode_qoi_to_bgra(&qoi).unwrap();
    assert_eq!((w, h), (2, 2));
    assert_eq!(dec, bgra);
}

#[test]
fn test_win11_fluent2_theme_and_4dip_grid() {
    let pal = current_palette();
    if pal.transparency && !pal.high_contrast {
        assert_eq!(pal.bg_surface.a, 0.0, "Transparent Acrylic must Clear(0,0,0,0)!");
    }
    assert_eq!(system_accent_color(true).a, 1.0);
    assert_eq!(LIST_LEFT, 16.0);
    assert_eq!(LIST_RIGHT, 464.0);
    assert_eq!(POPUP_LOGICAL_W, 480);
    assert_eq!(POPUP_PREVIEW_W, 780);
    assert!(SEARCH_EDIT_DIP.left > SEARCH_BOX_DIP.left && SEARCH_EDIT_DIP.right < SEARCH_BOX_DIP.right);
}

#[test]
fn test_preview_classifiers_guards_and_live_zero_gdi_leak() {
    use windows::Win32::System::Threading::{
        GetCurrentProcess, GetGuiResources, GR_GDIOBJECTS, GR_USEROBJECTS,
    };

    assert_eq!(FilePreviewKind::classify(Path::new("report.pdf")), FilePreviewKind::Pdf);
    assert_eq!(FilePreviewKind::classify(Path::new("deck.pptx")), FilePreviewKind::Office);
    assert_eq!(FilePreviewKind::classify(Path::new("sheet.xlsx")), FilePreviewKind::Office);
    assert_eq!(FilePreviewKind::classify(Path::new("doc.docx")), FilePreviewKind::Office);
    assert_eq!(FilePreviewKind::classify(Path::new("song.mp3")), FilePreviewKind::Audio);
    assert_eq!(FilePreviewKind::classify(Path::new("photo.png")), FilePreviewKind::Image);
    assert_eq!(FilePreviewKind::classify(Path::new("index.html")), FilePreviewKind::TextFile);
    assert_eq!(FilePreviewKind::classify(Path::new("track.mid")), FilePreviewKind::Audio);
    assert!(FilePreviewKind::classify(Path::new("custom.xyz")).is_rich_previewable());
    let png = encode_bgra_to_png_bytes(2, 2, &[10, 20, 30, 255, 40, 50, 60, 255, 70, 80, 90, 255, 100, 110, 120, 255]).unwrap();
    assert_eq!(&png[0..4], b"\x89PNG");
    assert!(is_network_path(Path::new(r"\\fileserver\share\big.pdf")));
    assert!(!is_network_path(Path::new(r"C:\Users\alice\doc.pdf")));
    assert_eq!(format_duration_100ns(222 * 10_000_000), "03:42");
    assert_eq!(format_bytes(1536), "1.5 KB");

    // Verify WinRT MediaPlayer initializes and stops cleanly with zero crash
    let mut player = AudioPreviewPlayer::new();
    player.stop();

    // Verify live Shell thumbnail extraction leaks ZERO GDI/USER handles over 30 runs
    let sample = Path::new(r"C:\Windows\notepad.exe");
    let _ = extract_file_thumbnail_sync_for_test(sample, 128);
    let proc = unsafe { GetCurrentProcess() };
    let gdi_before = unsafe { GetGuiResources(proc, GR_GDIOBJECTS) };
    let user_before = unsafe { GetGuiResources(proc, GR_USEROBJECTS) };

    for _ in 0..30 {
        if let Some((w, h, px)) = extract_file_thumbnail_sync_for_test(sample, 128) {
            assert_eq!(px.len(), (w * h * 4) as usize);
        }
    }

    let gdi_after = unsafe { GetGuiResources(proc, GR_GDIOBJECTS) };
    let user_after = unsafe { GetGuiResources(proc, GR_USEROBJECTS) };
    assert!(gdi_after <= gdi_before + 2, "GDI leak: {gdi_before} -> {gdi_after}");
    assert!(user_after <= user_before + 2, "USER leak: {user_before} -> {user_after}");
}

#[test]
fn test_empty_query_strict_chronological_order() {
    let mk = |id: u64, text: &str, ts: u64, frecency: f32, pinned: bool| ClipItem {
        id,
        hash: [id as u8; 32],
        kind: ClipKind::Text,
        text: text.to_string(),
        color_rgba: None,
        image: None,
        files: Vec::new(),
        source: SourceContext::default(),
        created_at: ts,
        last_used_at: ts,
        use_count: 1,
        frecency,
        pinned,
        expires_at: None,
    };

    let items = vec![
        mk(1, "old frequent", 1_000, 500.0, false),
        mk(2, "newest copy", 2_000, 1.0, false),
        mk(3, "pinned", 500, 1.0, true),
    ];
    let mut engine = SearchEngine::new();
    engine.rebuild(&items);
    let hits = engine.search("", None, "", 2_010, 10);
    let ids: Vec<u64> = hits.iter().map(|h| h.item_id).collect();
    assert_eq!(ids, vec![3, 2, 1], "Empty query must sort strictly: pinned first, then newest last_used_at!");
}

#[test]
fn test_advanced_query_syntax_normalization_highlights_and_ocr_excerpt() {
    use prismclip::core::model::ImageMeta;
    use prismclip::core::search::{
        extract_ocr_match_excerpt, find_highlight_utf16_ranges, normalize_text, parse_query,
    };

    // Fullwidth/halfwidth + case + fullwidth/halfwidth katakana + voiced marks normalization
    assert_eq!(normalize_text("ＡＢＣ123"), "abc123");
    assert_eq!(normalize_text("ｶﾞｷﾞｸﾞｹﾞｺﾞﾊﾟﾋﾟﾌﾟﾍﾟﾎﾟ"), "がぎぐげごぱぴぷぺぽ");
    assert_eq!(normalize_text("クリップボード"), "くりっぷぼーど");
    assert_eq!(normalize_text("ｸﾘｯﾌﾟﾎﾞｰﾄﾞ"), "くりっぷぼーど");

    let now = ClipItem::now_secs();
    let yesterday = now.saturating_sub(2 * 86_400);

    let mk = |id: u64, kind: ClipKind, text: &str, app: &str, ts: u64, pinned: bool| ClipItem {
        id,
        hash: [id as u8; 32],
        kind,
        text: text.to_string(),
        color_rgba: None,
        image: None,
        files: Vec::new(),
        source: SourceContext {
            app_name: app.to_string(),
            window_title: String::new(),
            source_url: None,
        },
        created_at: ts,
        last_used_at: ts,
        use_count: 1,
        frecency: 1.0,
        pinned,
        expires_at: None,
    };

    let mut img_item = mk(4, ClipKind::Image, "Image 100x100", "SnippingTool.exe", now, false);
    img_item.image = Some(ImageMeta {
        width: 100,
        height: 100,
        dhash: 0,
        blob_hash: [4u8; 32],
        byte_len: 1024,
        ocr_text: Some("請求書番号 INV-2026-9988 合計金額 12,800円".to_string()),
        qr_text: None,
        thumb_qoi: None,
        thumb_w: 0,
        thumb_h: 0,
    });

    let items = vec![
        mk(1, ClipKind::Text, "Rust Win32 Direct2D HUD", "Code.exe", now, true),
        mk(2, ClipKind::Url, "https://learn.microsoft.com/windows/msix", "chrome.exe", now, false),
        mk(3, ClipKind::Text, "Rust draft deprecated test", "notepad.exe", yesterday, false),
        img_item,
    ];

    let mut engine = SearchEngine::new();
    engine.rebuild(&items);

    // Multi-word AND + negative exclusion
    let hits = engine.search("rust -deprecated", None, "", now, 10);
    let ids: Vec<u64> = hits.iter().map(|h| h.item_id).collect();
    assert_eq!(ids, vec![1], "AND + -exclude must match only item 1");

    // app: filter
    let hits = engine.search("app:chrome", None, "", now, 10);
    assert_eq!(hits.iter().map(|h| h.item_id).collect::<Vec<_>>(), vec![2]);

    // type: filter
    let hits = engine.search("type:img", None, "", now, 10);
    assert_eq!(hits.iter().map(|h| h.item_id).collect::<Vec<_>>(), vec![4]);

    // is:pinned filter
    let hits = engine.search("is:pinned", None, "", now, 10);
    assert_eq!(hits.iter().map(|h| h.item_id).collect::<Vec<_>>(), vec![1]);

    // today filter (excludes item 3 from 2 days ago)
    let hits = engine.search("today", None, "", now, 10);
    let ids: Vec<u64> = hits.iter().map(|h| h.item_id).collect();
    assert!(!ids.contains(&3), "today must exclude 2-day-old items");
    assert!(ids.contains(&1) && ids.contains(&2) && ids.contains(&4));

    // Highlight UTF-16 ranges (fullwidth/kana/case-insensitive)
    let pq = parse_query("ｸﾘｯﾌﾟ 2026");
    let spans = find_highlight_utf16_ranges("PrismClip クリップ ２０２６", &pq.positive_terms);
    assert_eq!(spans.len(), 2, "Should highlight both 'クリップ' and '２０２６'");

    // OCR excerpt extraction
    let ocr_pq = parse_query("inv-2026");
    let excerpt = extract_ocr_match_excerpt("請求書番号 INV-2026-9988 合計金額 12,800円", &ocr_pq.positive_terms, 30);
    assert!(excerpt.as_deref().unwrap_or("").contains("INV-2026"));
}

#[test]
fn test_config_exclusions_max_items_and_clear_all() {
    use prismclip::core::config::{AppConfig, HotkeyPreset};

    let ts = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let dir = std::env::temp_dir().join(format!("prismclip_v05_cfg_{ts}"));

    let mut cfg = AppConfig::default();
    assert!(cfg.is_app_excluded("KeePass.exe"));
    assert!(cfg.is_app_excluded("1password"));
    assert!(!cfg.is_app_excluded("notepad.exe"));
    assert!(cfg.add_excluded_app("MyVault.exe"));
    assert!(cfg.is_app_excluded("myvault.exe"));
    assert_eq!(cfg.cycle_hotkey(), HotkeyPreset::CtrlShiftV);
    cfg.onboarding_seen = true;
    cfg.save(&dir).unwrap();

    let reloaded = AppConfig::load(&dir);
    assert_eq!(reloaded.hotkey, HotkeyPreset::CtrlShiftV);
    assert!(reloaded.onboarding_seen);
    assert!(reloaded.is_app_excluded("MyVault.exe"));

    let mut store = ClipStore::open(&dir).unwrap();
    let id1 = store.add_text("pinned item".into(), SourceContext::default()).unwrap().unwrap();
    let _id2 = store.add_text("temp item".into(), SourceContext::default()).unwrap().unwrap();
    store.toggle_pin(id1).unwrap();
    assert_eq!(store.items().len(), 2);

    // Clear unpinned preserves pinned
    let removed = store.clear_all(true).unwrap();
    assert_eq!(removed, 1);
    assert_eq!(store.items().len(), 1);
    assert_eq!(store.items()[0].id, id1);

    // Clear all removes everything
    let removed_all = store.clear_all(false).unwrap();
    assert_eq!(removed_all, 1);
    assert!(store.items().is_empty());

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn test_security_dpapi_wal_encryption_password_detection_and_lock_purge() {
    use prismclip::core::detector::is_likely_secret;
    use prismclip::core::storage::{dpapi_protect, dpapi_unprotect};

    // DPAPI roundtrip
    let sample = b"prismclip-dpapi-roundtrip-check";
    let enc = dpapi_protect(sample).expect("DPAPI CryptProtectData must succeed on Windows");
    assert_ne!(enc.as_slice(), sample);
    let dec = dpapi_unprotect(&enc).expect("DPAPI CryptUnprotectData must succeed");
    assert_eq!(dec.as_slice(), sample);

    // High-entropy password & credential detection (zero false positives on normal strings)
    assert!(is_likely_secret("K9#mP2$vL8!qR4x"), "Random strong password must be detected as Secret");
    assert!(is_likely_secret("Tr0ub4dor&3!"), "4-class password must be detected as Secret");
    assert!(is_likely_secret("postgres://admin:S3cr3tPass@db.internal/prod"));
    assert!(is_likely_secret("Bearer eyJhbGciOiJIUzI1NiJ9.abc.def"));
    assert!(!is_likely_secret("https://learn.microsoft.com/en-us/windows/msix/"));
    assert!(!is_likely_secret(r"C:\Users\alice\prismclip\src\main.rs"));
    assert!(!is_likely_secret("#1E90FF"));
    assert!(!is_likely_secret("HelloWorld2026"));

    // WAL on disk must NOT contain plaintext (DPAPI-encrypted!) & secrets stay RAM-only
    let ts = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let dir = std::env::temp_dir().join(format!("prismclip_v05_sec_{ts}"));
    {
        let mut store = ClipStore::open(&dir).unwrap();
        let probe = "TopSecretPlaintextProbe_9911_ReadableOnlyViaDPAPI";
        store.add_text(probe.into(), SourceContext::default()).unwrap();
        store.add_text("K9#mP2$vL8!qR4x".into(), SourceContext::default()).unwrap();
        assert_eq!(store.items().len(), 2);

        let wal_bytes = std::fs::read(dir.join("history.wal")).unwrap();
        assert!(
            !wal_bytes.windows(probe.len()).any(|w| w == probe.as_bytes()),
            "history.wal must be DPAPI-encrypted and never contain plaintext!"
        );

        // Lock-screen immediate purge removes only secrets
        let purged = store.purge_all_secrets();
        assert_eq!(purged, 1);
        assert_eq!(store.items().len(), 1);
    }
    {
        let store = ClipStore::open(&dir).unwrap();
        assert_eq!(store.items().len(), 1);
        assert_eq!(store.items()[0].text, "TopSecretPlaintextProbe_9911_ReadableOnlyViaDPAPI");
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn test_large_item_highlight_and_ocr_bounded_latency() {
    use prismclip::core::search::{extract_ocr_match_excerpt, find_highlight_utf16_ranges};
    use std::time::Instant;

    let huge = "alpha beta gamma delta ".repeat(10_000); // ~230 KB
    let terms = vec!["alpha".to_string()];

    let t0 = Instant::now();
    let spans = find_highlight_utf16_ranges(&huge, &terms);
    let excerpt = extract_ocr_match_excerpt(&huge, &terms, 44);
    let elapsed_ms = t0.elapsed().as_millis();

    assert!(spans.len() <= 8, "Highlight spans must be capped at 8, got {}", spans.len());
    assert!(!spans.is_empty());
    assert!(excerpt.is_some());
    assert!(elapsed_ms < 50, "Large item highlight/excerpt took too long: {elapsed_ms}ms");
}

#[test]
fn test_time_scope_default_today_and_search_auto_widen() {
    use prismclip::core::search::TimeScope;

    let now = ClipItem::now_secs();
    let d3 = now.saturating_sub(3 * 86_400);
    let d14 = now.saturating_sub(14 * 86_400);

    let mk = |id: u64, text: &str, ts: u64, pinned: bool| ClipItem {
        id,
        hash: [id as u8; 32],
        kind: ClipKind::Text,
        text: text.to_string(),
        color_rgba: None,
        image: None,
        files: Vec::new(),
        source: SourceContext::default(),
        created_at: ts,
        last_used_at: ts,
        use_count: 1,
        frecency: 1.0,
        pinned,
        expires_at: None,
    };

    let items = vec![
        mk(1, "pinned ancient note", d14, true),
        mk(2, "today fresh note", now, false),
        mk(3, "three days ago note", d3, false),
        mk(4, "fortnight archive keyword_xyz", d14, false),
    ];
    let mut engine = SearchEngine::new();
    engine.rebuild(&items);

    // Default Today scope: pinned + today only
    let today_ids: Vec<u64> = engine
        .search_scoped("", None, TimeScope::Today, "", now, 20)
        .into_iter()
        .map(|h| h.item_id)
        .collect();
    assert_eq!(today_ids, vec![1, 2]);

    // 7d scope: pinned + today + 3 days ago
    let week_ids: Vec<u64> = engine
        .search_scoped("", None, TimeScope::Days7, "", now, 20)
        .into_iter()
        .map(|h| h.item_id)
        .collect();
    assert_eq!(week_ids, vec![1, 2, 3]);

    // Typing a query while in Today scope automatically searches All history
    let search_ids: Vec<u64> = engine
        .search_scoped("keyword_xyz", None, TimeScope::Today, "", now, 20)
        .into_iter()
        .map(|h| h.item_id)
        .collect();
    assert_eq!(search_ids, vec![4]);
}
