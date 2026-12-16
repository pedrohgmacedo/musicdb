//! Integration tests against the private local real-library corpus (`MUSICDB_CORPUS_DIR`).
//!
//! Each test returns early when its fixture is not present on disk (e.g. in CI).

use std::path::{Path, PathBuf};

use musicdb::{
    DistinguishedPlaylistKind, EmbeddedArtworkKind, Library, SmartLimitUnit, SmartSelectionMethod,
    SuggestionFlag,
};

/// Resolves a path inside the local test corpus directory (`MUSICDB_CORPUS_DIR` if set,
/// otherwise the parent workspace directory of `CARGO_MANIFEST_DIR`).
fn corpus_path(rel: &str) -> PathBuf {
    let base = std::env::var("MUSICDB_CORPUS_DIR").map_or_else(
        |_| {
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .join("corpus")
        },
        PathBuf::from,
    );
    base.join(rel)
}

#[test]
fn test_snapshot_library_and_smart_playlists() {
    let snap =
        corpus_path("snapshots/2026-11-07-initial-bitflags/03_smart_playlists/Library.musicdb");
    if !snap.exists() {
        return;
    }
    let lib = Library::open(&snap).expect("open snapshot 03_smart_playlists");
    assert_eq!(lib.tracks.len(), 33891);
    assert_eq!(lib.albums.len(), 11806);
    assert_eq!(lib.artists.len(), 6480);

    let f1 = lib
        .playlist_by_name("TEST_SMART_FIELDS_1")
        .expect("TEST_SMART_FIELDS_1");
    assert!(f1.is_smart);
    let f2 = lib
        .playlist_by_name("TEST_SMART_FIELDS_2")
        .expect("TEST_SMART_FIELDS_2");
    assert!(f2.is_smart);
    let fav_songs = lib.playlist_by_name("Favourite Songs").expect("Favourite Songs");
    assert_eq!(fav_songs.system_kind, DistinguishedPlaylistKind::FavoriteSongs);
    assert_eq!(fav_songs.system_kind.raw(), 61);
    let hidden_cloud = lib
        .playlist_by_name("Hidden Cloud PlaylistOnly Tracks")
        .expect("Hidden Cloud PlaylistOnly Tracks");
    assert_eq!(
        hidden_cloud.system_kind,
        DistinguishedPlaylistKind::HiddenCloudPlaylistOnlyTracks
    );
    let opts = lib
        .playlist_by_name("TEST_SMART_OPTIONS")
        .expect("TEST_SMART_OPTIONS");
    let cfg = opts.smart_playlist.as_ref().expect("smart_playlist config");
    assert!(!cfg.live_updating);
    assert!(cfg.match_rules);
    assert!(cfg.match_only_checked_items);
    let lim = cfg.limit.as_ref().expect("limit enabled");
    assert_eq!(lim.count, 40);
    assert_eq!(lim.unit, SmartLimitUnit::Megabytes);
    assert_eq!(lim.selection, SmartSelectionMethod::MostRecentlyPlayed);
}

#[test]
fn test_historical_bundles_and_sidecar_plists() {
    let bundle_2026 = corpus_path("library-data/2026-11-01/Apple Music Library.musiclibrary");
    if !bundle_2026.exists() {
        return;
    }
    let lib = Library::open(&bundle_2026).expect("open 2026-11-01 bundle");
    assert_eq!(lib.tracks.len(), 33852);
    assert_eq!(lib.albums.len(), 11777);
    assert_eq!(lib.artists.len(), 6465);
    assert_eq!(lib.playlists.len(), 239);
    assert!(
        lib.metadata.date_cloud_purchase_history_modified.is_some(),
        "cloud library plma+112..120 Unix timestamp should decode"
    );

    let raw_2026 = musicdb::RawLibraryFile::open(bundle_2026.join("Library.musicdb"))
        .expect("raw 2026-11-01 Library.musicdb");
    let raw_playlists = raw_2026
        .sections
        .iter()
        .find_map(|s| match &s.child {
            musicdb::sections::HsmaChild::PlaylistList(pl) => Some(pl.playlists.as_slice()),
            _ => None,
        })
        .expect("PlaylistList section");
    let mut synced_playlists = 0usize;
    for pl in raw_playlists {
        let h = &pl.header;
        if h.cloud_playlist_saga_id_1 != 0 {
            assert_eq!(h.is_cloud_synced, 1);
            assert_eq!(u64::from(h.cloud_playlist_saga_id_3), h.cloud_playlist_saga_id_1);
            synced_playlists += 1;
        } else {
            assert_eq!(h.is_cloud_synced, 0);
            assert_eq!(h.cloud_playlist_saga_id_3, 0);
        }
    }
    assert!(synced_playlists > 200);

    let songs_vp = lib
        .metadata
        .songs_view_preferences
        .as_ref()
        .expect("Songs.plist loaded");
    assert_eq!(songs_vp.view_as.as_deref(), Some("List"));
    assert_eq!(songs_vp.sort_field.as_deref(), Some("CloudOrArtist"));
    assert_eq!(songs_vp.sort_ascending, Some(true));
    assert!(songs_vp.visible_columns.contains(&"Title".to_string()));
    assert!(songs_vp.visible_columns.contains(&"Artist".to_string()));

    let rush_studio = lib.playlist_by_id("120CFE21FE026F37").expect("Rush: Studio playlist");
    let r_vp = rush_studio
        .view_preferences
        .as_ref()
        .expect("Playlist_120cfe21fe026f37.plist loaded");
    assert_eq!(r_vp.view_as.as_deref(), Some("Albums"));
    assert_eq!(r_vp.sort_field.as_deref(), Some("Year"));
}

#[test]
fn test_2026_11_23_offline_local_probes() {
    let snap = corpus_path(
        "snapshots/2026-11-23-offline-local-probes/03_local_video_and_lossless_audio/Apple Music Library.musiclibrary/Library.musicdb",
    );
    if !snap.exists() {
        return;
    }
    let raw =
        musicdb::RawLibraryFile::open(&snap).expect("parse 03_local_video_and_lossless_audio");
    let tracks = raw
        .sections
        .iter()
        .find_map(|s| match &s.child {
            musicdb::sections::HsmaChild::TrackList(tl) => Some(tl.tracks.as_slice()),
            _ => None,
        })
        .expect("TrackList section");

    // 1. itma[54] (has_asset_info_plist) is an exact bijection with boma 0x001D across all 33,980 tracks
    let mut with_1d = 0usize;
    for t in tracks {
        let has_1d = t.bomas.iter().any(|b| b.subtype == 0x001D);
        assert_eq!(
            t.header.has_asset_info_plist != 0,
            has_1d,
            "itma[54] mismatch on track {:016X}",
            t.header.track_persistent_id,
        );
        if has_1d {
            with_1d += 1;
        }
    }
    assert_eq!(with_1d, 15);

    // 2. Local 720p 29.97fps MP4 video: is_local_video == 1 and VideoInfo matches avcC/stts
    let local_vid = tracks
        .iter()
        .find(|t| t.header.track_persistent_id == 0xAC4A_A560_6D9B_880C)
        .expect("local 720p video track");
    let vid_num = local_vid
        .bomas
        .iter()
        .find_map(|b| match &b.payload {
            musicdb::sections::BomaPayload::TrackNumerics(n) => Some(n),
            _ => None,
        })
        .expect("local video TrackNumerics");
    assert_eq!(vid_num.is_local_video, 1);
    assert_eq!(vid_num.file_type_fourcc_str().as_deref(), Some("MP4 "));
    assert_eq!(vid_num.container_format_kind, 51);
    assert_eq!(vid_num.has_embedded_artwork, 128);

    let vi = local_vid
        .bomas
        .iter()
        .find_map(|b| match &b.payload {
            musicdb::sections::BomaPayload::VideoInfo(v) => Some(v),
            _ => None,
        })
        .expect("local video VideoInfo");
    assert_eq!((vi.width, vi.height), (1280, 720));
    assert_eq!(vi.avc_profile_idc, 100);
    assert_eq!(vi.avc_level_idc, 31);
    assert_eq!(vi.frame_rate_milli, 29_970);
    assert_eq!(vi.color_bit_depth, 24);

    // 3. ALAC (fmt=60), WAV (fmt=70), AIFF (fmt=70) format codes
    assert_local_lossless_format_codes(tracks);

    // 4. High-level domain model exposes Track::video_info and EmbeddedArtworkKind::VideoPosterFrame
    assert_domain_local_video_fields(&raw);
}

fn assert_local_lossless_format_codes(tracks: &[musicdb::sections::TrackItem]) {
    for (pid, expected_fcc, expected_fmt) in [
        (0xD98A_C926_FB1A_C81B, "M4A ", 60u16),
        (0x8B60_5B7E_8111_8CE6, "WAV ", 70u16),
        (0x989C_F90D_6A53_71D8, "AIFF", 70u16),
    ] {
        let track = tracks
            .iter()
            .find(|t| t.header.track_persistent_id == pid)
            .expect("local format probe track");
        let num = track
            .bomas
            .iter()
            .find_map(|b| match &b.payload {
                musicdb::sections::BomaPayload::TrackNumerics(n) => Some(n),
                _ => None,
            })
            .expect("local format TrackNumerics");
        assert_eq!(num.is_local_video, 0);
        assert_eq!(num.file_type_fourcc_str().as_deref(), Some(expected_fcc));
        assert_eq!(num.container_format_kind, expected_fmt);
    }
}

fn assert_domain_local_video_fields(raw: &musicdb::RawLibraryFile) {
    let lib = Library::from(raw);
    let dom_vid = lib
        .track_by_id(0xAC4A_A560_6D9B_880Cu64)
        .expect("domain local 720p video track");
    assert_eq!(dom_vid.embedded_artwork, Some(EmbeddedArtworkKind::VideoPosterFrame));
    assert!(!dom_vid.has_embedded_artwork());
    let dom_vi = dom_vid.video_info.as_ref().expect("domain video_info");
    assert_eq!((dom_vi.width, dom_vi.height), (1280, 720));
    assert_eq!(dom_vi.codec_fourcc.as_deref(), Some("avc1"));
    assert_eq!(dom_vi.avc_profile_idc, 100);
    assert_eq!(dom_vi.avc_level_idc, 31);
    assert_eq!(dom_vi.frame_rate_milli, 29_970);
    assert_eq!(dom_vi.color_bit_depth, 24);
}

fn assert_raw_album_and_playlist_flag_invariants(raw: &musicdb::RawLibraryFile) {
    for section in &raw.sections {
        match &section.child {
            musicdb::sections::HsmaChild::AlbumList(al) => {
                for album in &al.albums {
                    let has_136 = album.bomas.iter().any(|b| b.subtype == 0x0136);
                    let expected = if has_136 { 2 } else { 0 };
                    assert_eq!(album.header.catalog_genre_flag, expected);
                }
            }
            musicdb::sections::HsmaChild::PlaylistList(pl) => {
                for playlist in &pl.playlists {
                    assert_eq!(
                        playlist.header.is_cloud_synced_flag != 0,
                        playlist.header.is_cloud_synced != 0
                    );
                }
            }
            _ => {}
        }
    }
}

fn assert_baseline_cloud_invariants(lib: &Library) {
    let base_lyrics = lib.tracks.iter().filter(|t| t.cloud_lyrics.is_some()).count();
    let base_tokens = lib.tracks.iter().filter(|t| t.cloud_lyrics_token.is_some()).count();
    let base_pending = lib.tracks.iter().filter(|t| t.has_pending_cloud_lyrics).count();
    assert_eq!((base_lyrics, base_tokens, base_pending), (3369, 3378, 9));
    assert!(
        lib.tracks
            .iter()
            .filter(|t| t.cloud_lyrics.is_some())
            .all(|t| t.has_custom_lyrics)
    );
    assert!(
        lib.tracks
            .iter()
            .any(|t| t.cloud_artwork_url.is_some() && t.cloud_artwork_color_values.is_some())
    );
    assert!(
        lib.tracks
            .iter()
            .any(|t| t.cloud_universal_library_id.is_some() && t.redownload_params.is_some())
    );
    assert!(
        lib.playlists
            .iter()
            .any(|p| p.version_hash.is_some() && p.motion_artwork_url.is_some())
    );
}

#[test]
fn test_2026_11_30_sign_out_and_in_invariants() {
    let base_p = corpus_path(
        "snapshots/2026-11-30-account-sign-out-and-in/00_baseline/Apple Music Library.musiclibrary/Library.musicdb",
    );
    let out_p = corpus_path(
        "snapshots/2026-11-30-account-sign-out-and-in/01_signed_out_state/Apple Music Library.musiclibrary/Library.musicdb",
    );
    let in_p = corpus_path(
        "snapshots/2026-11-30-account-sign-out-and-in/02_signed_back_in_synced/Apple Music Library.musiclibrary/Library.musicdb",
    );
    if !base_p.exists() || !out_p.exists() || !in_p.exists() {
        return;
    }

    let raw_base = musicdb::RawLibraryFile::open(&base_p).expect("open 00_baseline");
    assert_raw_album_and_playlist_flag_invariants(&raw_base);
    assert_baseline_cloud_invariants(&Library::from(&raw_base));

    let raw_out = musicdb::RawLibraryFile::open(&out_p).expect("open 01_signed_out_state");
    assert_raw_album_and_playlist_flag_invariants(&raw_out);
    let lib_out = Library::from(&raw_out);
    assert_eq!(lib_out.tracks.iter().filter(|t| t.has_pending_cloud_lyrics).count(), 0);
    assert!(
        lib_out
            .artists
            .iter()
            .any(|a| a.suggestion_flag == SuggestionFlag::None)
    );
    assert!(
        !lib_out
            .artists
            .iter()
            .any(|a| a.suggestion_flag == SuggestionFlag::Favorite)
    );

    let raw_in = musicdb::RawLibraryFile::open(&in_p).expect("open 02_signed_back_in_synced");
    assert_raw_album_and_playlist_flag_invariants(&raw_in);
    let lib_in = Library::from(&raw_in);
    assert_eq!(lib_in.tracks.iter().filter(|t| t.has_pending_cloud_lyrics).count(), 3378);
    assert!(
        lib_in
            .artists
            .iter()
            .filter(|a| a.suggestion_flag == SuggestionFlag::Favorite)
            .count()
            >= 61
    );
}

fn collect_verified_musicdb_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            collect_verified_musicdb_files(&p, out);
        } else if p.extension().and_then(|e| e.to_str()) == Some("musicdb") {
            out.push(p);
        }
    }
}

#[test]
#[ignore = "exhaustive multi-file corpus round-trip; run once in release via `cargo test --release --test corpus -- --ignored`"]
fn test_all_verified_corpus_musicdb_files_parse_and_roundtrip_losslessly() {
    let mut files = Vec::new();
    for subdir in ["library-data", "snapshots"] {
        let dir = corpus_path(subdir);
        if dir.is_dir() {
            collect_verified_musicdb_files(&dir, &mut files);
        }
    }
    if files.is_empty() {
        return;
    }
    files.sort();
    for path in &files {
        let raw_bytes = musicdb::load_raw_musicdb(path)
            .unwrap_or_else(|e| panic!("decrypt {}: {e}", path.display()));
        let parsed = musicdb::RawLibraryFile::from_raw_bytes(&raw_bytes)
            .unwrap_or_else(|e| panic!("parse {}: {e}", path.display()));
        let framing_issues = parsed.validate_framing();
        assert!(
            framing_issues.is_empty(),
            "unexpected framing issues on {}: {:?}",
            path.display(),
            framing_issues
        );
        let reserialized = parsed
            .to_raw_bytes()
            .unwrap_or_else(|e| panic!("serialize {}: {e}", path.display()));
        assert_eq!(reserialized, raw_bytes, "round-trip mismatch on {}", path.display());
    }
}

#[cfg(feature = "json")]
#[test]
#[ignore = "real-library Layer-1 JSON lossless round-trip; run in release via `cargo test --release --test corpus -- --ignored`"]
fn test_representative_corpus_layer1_json_roundtrip_losslessly() {
    let candidates = [
        corpus_path("library-data/2026-11-01/Apple Music Library.musiclibrary/Library.musicdb"),
        corpus_path("snapshots/2026-11-07-initial-bitflags/03_smart_playlists/Library.musicdb"),
    ];
    for path in candidates {
        if !path.exists() {
            continue;
        }
        let raw_bytes = musicdb::load_raw_musicdb(&path)
            .unwrap_or_else(|e| panic!("decrypt {}: {e}", path.display()));
        let parsed = musicdb::RawLibraryFile::from_raw_bytes(&raw_bytes)
            .unwrap_or_else(|e| panic!("parse {}: {e}", path.display()));
        let json = parsed
            .to_json_compact()
            .unwrap_or_else(|e| panic!("to_json_compact {}: {e}", path.display()));
        let back = musicdb::RawLibraryFile::from_json_str(&json)
            .unwrap_or_else(|e| panic!("from_json_str {}: {e}", path.display()));
        assert_eq!(back, parsed, "Layer-1 AST mismatch on {}", path.display());
        let reserialized = back
            .to_raw_bytes()
            .unwrap_or_else(|e| panic!("to_raw_bytes {}: {e}", path.display()));
        assert_eq!(
            reserialized,
            raw_bytes,
            "Layer-1 JSON round-trip byte mismatch on {}",
            path.display()
        );
    }
}

#[cfg(feature = "cli")]
fn assert_corpus_raw_preserved(
    raw: &serde_json::Value,
    enriched: &serde_json::Value,
    rule_fields: &std::collections::HashSet<&str>,
    path: &str,
) {
    match (raw, enriched) {
        (serde_json::Value::Object(raw_map), serde_json::Value::Object(enr_map)) => {
            assert_eq!(raw_map.len(), enr_map.len(), "object key count changed at {path}");
            for (k, raw_v) in raw_map {
                let enr_v = enr_map.get(k).unwrap_or_else(|| {
                    panic!("enrichment dropped key `{k}` at {path}");
                });
                if raw_v.is_number() && rule_fields.contains(k.as_str()) {
                    if let Some(s) = enr_v.as_str() {
                        assert!(
                            s.contains(&raw_v.to_string()),
                            "enriched string `{s}` at {path}.{k} lost raw value {raw_v}"
                        );
                    } else {
                        assert_eq!(raw_v, enr_v, "unexpected change at {path}.{k}");
                    }
                } else {
                    assert_corpus_raw_preserved(raw_v, enr_v, rule_fields, &format!("{path}.{k}"));
                }
            }
        }
        (serde_json::Value::Array(raw_arr), serde_json::Value::Array(enr_arr)) => {
            assert_eq!(raw_arr.len(), enr_arr.len(), "array length changed at {path}");
            for (idx, (rv, ev)) in raw_arr.iter().zip(enr_arr.iter()).enumerate() {
                assert_corpus_raw_preserved(rv, ev, rule_fields, &format!("{path}[{idx}]"));
            }
        }
        _ => assert_eq!(raw, enriched, "untouched raw value modified at {path}"),
    }
}

#[cfg(feature = "cli")]
fn run_corpus_cmd_stdout(cmd: &str, args: &[&str]) -> Vec<u8> {
    let out = std::process::Command::new(cmd)
        .args(args)
        .output()
        .unwrap_or_else(|e| panic!("run {cmd}: {e}"));
    assert!(
        out.status.success(),
        "{cmd} {:?} failed:\n{}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
}

#[cfg(feature = "cli")]
#[test]
#[ignore = "real-library jq/python enrichment smoke test; run in release via `cargo test --release --test corpus -- --ignored`"]
fn test_representative_corpus_dump_raw_enrichment_scripts() {
    let path =
        corpus_path("snapshots/2026-11-07-initial-bitflags/03_smart_playlists/Library.musicdb");
    if !path.exists() {
        return;
    }
    let dir = tempfile::tempdir().expect("create tempdir");
    let bin = env!("CARGO_BIN_EXE_musicdb");
    let sym_file = dir.path().join("symbols.json");
    let raw_file = dir.path().join("raw.json");
    let jq_file = dir.path().join("enrich-raw.jq");
    let py_file = dir.path().join("enrich-raw.py");
    let sym_s = sym_file.to_str().unwrap();
    let raw_s = raw_file.to_str().unwrap();
    let jq_s = jq_file.to_str().unwrap();
    let py_s = py_file.to_str().unwrap();

    run_corpus_cmd_stdout(bin, &["dump-raw", "--symbols", "-o", sym_s]);
    run_corpus_cmd_stdout(bin, &["scripts", "enrich-raw.jq", "-o", jq_s]);
    run_corpus_cmd_stdout(bin, &["scripts", "enrich-raw.py", "-o", py_s]);
    run_corpus_cmd_stdout(bin, &["dump-raw", path.to_str().unwrap(), "--compact", "-o", raw_s]);

    let sym_val: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&sym_file).unwrap()).unwrap();
    let rule_fields: std::collections::HashSet<&str> = sym_val["field_rules"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["field"].as_str().unwrap())
        .collect();
    let raw_val: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&raw_file).unwrap()).unwrap();

    let jq_stdout = run_corpus_cmd_stdout("jq", &["--slurpfile", "sym", sym_s, "-f", jq_s, raw_s]);
    let jq_val: serde_json::Value = serde_json::from_slice(&jq_stdout).unwrap();
    assert_corpus_raw_preserved(&raw_val, &jq_val, &rule_fields, "$");

    let py_stdout =
        run_corpus_cmd_stdout("uv", &["run", py_s, "--symbols", sym_s, "-i", raw_s, "--stdout"]);
    let py_val: serde_json::Value = serde_json::from_slice(&py_stdout).unwrap();
    assert_corpus_raw_preserved(&raw_val, &py_val, &rule_fields, "$");
    assert_eq!(py_val, jq_val, "jq and python corpus outputs diverged");
    assert_eq!(py_stdout, jq_stdout, "jq and python corpus key order/formatting diverged");

    // Verify `dump-raw` -> `ingest-raw` reproduces exact decrypted raw bytes and valid encrypted .musicdb
    let ingested_raw = dir.path().join("ingested.bin");
    run_corpus_cmd_stdout(
        bin,
        &[
            "ingest-raw",
            "-i",
            raw_s,
            "-o",
            ingested_raw.to_str().unwrap(),
        ],
    );
    let orig_raw = musicdb::load_raw_musicdb(&path).expect("load_raw_musicdb");
    assert_eq!(
        std::fs::read(&ingested_raw).unwrap(),
        orig_raw,
        "ingest-raw raw bytes diverged from original decrypted bytes"
    );

    let ingested_enc = dir.path().join("ingested.musicdb");
    run_corpus_cmd_stdout(
        bin,
        &[
            "ingest-raw",
            "-i",
            raw_s,
            "--encrypt",
            "-o",
            ingested_enc.to_str().unwrap(),
        ],
    );
    let decrypted_enc =
        musicdb::load_raw_musicdb(&ingested_enc).expect("decrypt ingested .musicdb");
    let header_size =
        usize::try_from(musicdb::RawLibraryFile::open(&path).unwrap().outer_header.header_size)
            .unwrap();
    assert_eq!(
        decrypted_enc[header_size..],
        orig_raw[header_size..],
        "ingest-raw --encrypt inner sections diverged from original"
    );
}
