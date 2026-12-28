//! End-to-end CLI integration tests for core `musicdb` subcommands using synthetic Rush fixtures.

#![cfg(feature = "cli")]

use std::process::Command;

use musicdb::{DEFAULT_MUSICDB_KEY, compress_and_encrypt_bytes, load_raw_musicdb};
use serde_json::Value;

const LIB_PID: u64 = 0x2112_0000_0000_0001;
const ALBUM_PID: u64 = 0xAA00_0000_0000_0001;
const ARTIST_PID: u64 = 0xBB00_0000_0000_0001;
const PLAYLIST_PID: u64 = 0xCC00_0000_0000_0001;
const TRACK_TOM_SAWYER: u64 = 0x2112_0000_0000_0010;
const TRACK_LIMELIGHT: u64 = 0x2112_0000_0000_0011;
const TRACK_YYZ: u64 = 0x2112_0000_0000_0012;
const TS_2026_OCT: u32 = 3_876_136_992;

fn put_u16(buf: &mut [u8], off: usize, val: u16) {
    buf[off..off + 2].copy_from_slice(&val.to_le_bytes());
}

fn put_u32(buf: &mut [u8], off: usize, val: u32) {
    buf[off..off + 4].copy_from_slice(&val.to_le_bytes());
}

fn put_i32(buf: &mut [u8], off: usize, val: i32) {
    buf[off..off + 4].copy_from_slice(&val.to_le_bytes());
}

fn put_u64(buf: &mut [u8], off: usize, val: u64) {
    buf[off..off + 8].copy_from_slice(&val.to_le_bytes());
}

fn make_boma(subtype: u32, payload: &[u8]) -> Vec<u8> {
    let total = 20u32 + u32::try_from(payload.len()).unwrap();
    let mut buf = vec![0u8; 20];
    buf[0..4].copy_from_slice(b"boma");
    put_u32(&mut buf, 4, 20);
    put_u32(&mut buf, 8, total);
    put_u32(&mut buf, 12, subtype);
    buf.extend_from_slice(payload);
    buf
}

fn make_str_boma(subtype: u32, text: &str) -> Vec<u8> {
    let mut utf16 = Vec::new();
    for unit in text.encode_utf16() {
        utf16.extend_from_slice(&unit.to_le_bytes());
    }
    let mut payload = vec![0u8; 16];
    put_u32(&mut payload, 0, 1); // UTF-16LE
    put_u32(&mut payload, 4, u32::try_from(utf16.len()).unwrap());
    payload.extend_from_slice(&utf16);
    make_boma(subtype, &payload)
}

fn wrap_hsma(subtype: u32, child: &[u8]) -> Vec<u8> {
    let mut hdr = vec![0u8; 56];
    hdr[0..4].copy_from_slice(b"hsma");
    put_u32(&mut hdr, 4, 56);
    put_u32(&mut hdr, 8, 56 + u32::try_from(child.len()).unwrap());
    put_u32(&mut hdr, 12, subtype);
    hdr.extend_from_slice(child);
    hdr
}

struct TrackSpec<'a> {
    pid: u64,
    counter: u32,
    title: &'a str,
    track_no: u16,
    duration_ms: u32,
    plays: u32,
}

fn make_track_item(spec: &TrackSpec<'_>) -> Vec<u8> {
    let mut num = vec![0u8; 364];
    put_u32(&mut num, 0, spec.counter);
    put_u32(&mut num, 4, 1); // local subrecord
    put_u64(&mut num, 8, spec.pid);
    put_u32(&mut num, 28, 1); // unk_28_32
    num[60..64].copy_from_slice(&44_100.0f32.to_le_bytes());
    put_u32(&mut num, 64, 0x4D34_4120); // "M4A "
    put_u16(&mut num, 78, 51); // MPEG-4 AAC
    put_u32(&mut num, 88, 256); // bit_rate
    put_u32(&mut num, 92, TS_2026_OCT); // date_added
    put_u32(&mut num, 128, TS_2026_OCT); // date_modified
    put_u32(&mut num, 148, 0x6D70_3461); // "mp4a"
    put_u32(&mut num, 156, spec.duration_ms);
    put_u32(&mut num, 296, 8_900_000); // file_size
    put_u32(&mut num, 356, TS_2026_OCT); // date_cloud_synced

    let mut ps = vec![0u8; 52];
    put_u64(&mut ps, 0, spec.pid);
    put_u32(&mut ps, 12, spec.plays);
    put_u32(&mut ps, 16, spec.plays);

    let bomas = [
        make_str_boma(0x0002, spec.title),
        make_str_boma(0x0003, "Moving Pictures"),
        make_str_boma(0x0004, "Rush"),
        make_boma(0x0001, &num),
        make_boma(0x0017, &ps),
    ];
    let boma_bytes: usize = bomas.iter().map(Vec::len).sum();
    let mut item = vec![0u8; 376];
    item[0..4].copy_from_slice(b"itma");
    put_u32(&mut item, 4, 376);
    put_u32(&mut item, 8, 376 + u32::try_from(boma_bytes).unwrap());
    put_u32(&mut item, 12, u32::try_from(bomas.len()).unwrap());
    put_u64(&mut item, 16, spec.pid);
    put_u32(&mut item, 24, spec.counter);
    item[31] = u8::from(spec.plays > 0);
    item[55] = u8::from(spec.plays > 0);
    item[57] = 1; // downloaded
    item[66..72].copy_from_slice(&[0x80; 6]); // auto_sort_flags (no sort bomas)
    put_u16(&mut item, 84, 1); // disc_number
    put_u16(&mut item, 90, 1); // disc_total
    put_u32(&mut item, 108, 1); // media_kind = music
    put_u16(&mut item, 116, 7); // track_total
    put_u16(&mut item, 160, spec.track_no);
    put_u32(&mut item, 168, 1981); // year
    put_u64(&mut item, 172, ALBUM_PID);
    put_u64(&mut item, 180, ARTIST_PID);
    put_u32(&mut item, 352, TS_2026_OCT);
    for b in &bomas {
        item.extend_from_slice(b);
    }
    item
}

fn make_album_list() -> Vec<u8> {
    let bomas = [
        make_str_boma(0x012C, "Moving Pictures"),
        make_str_boma(0x012D, "Rush"),
    ];
    let boma_bytes: usize = bomas.iter().map(Vec::len).sum();
    let mut item = vec![0u8; 140];
    item[0..4].copy_from_slice(b"iama");
    put_u32(&mut item, 4, 140);
    put_u32(&mut item, 8, 140 + u32::try_from(boma_bytes).unwrap());
    put_u32(&mut item, 12, 2);
    put_u64(&mut item, 16, ALBUM_PID);
    put_u64(&mut item, 32, TRACK_TOM_SAWYER);
    for b in &bomas {
        item.extend_from_slice(b);
    }

    let mut list = vec![0u8; 48];
    list[0..4].copy_from_slice(b"lama");
    put_u32(&mut list, 4, 48);
    put_u32(&mut list, 8, 1);
    list.extend_from_slice(&item);
    list
}

fn make_artist_list() -> Vec<u8> {
    let name = make_str_boma(0x0190, "Rush");
    let mut item = vec![0u8; 132];
    item[0..4].copy_from_slice(b"iAma");
    put_u32(&mut item, 4, 132);
    put_u32(&mut item, 8, 132 + u32::try_from(name.len()).unwrap());
    put_u32(&mut item, 12, 1);
    put_u64(&mut item, 16, ARTIST_PID);
    item.extend_from_slice(&name);

    let mut list = vec![0u8; 48];
    list[0..4].copy_from_slice(b"lAma");
    put_u32(&mut list, 4, 48);
    put_u32(&mut list, 8, 1);
    list.extend_from_slice(&item);
    list
}

fn make_playlist_list(track_pids: &[u64]) -> Vec<u8> {
    let mut bomas = vec![make_str_boma(0x00C8, "Rush: Studio")];
    for (idx, &pid) in track_pids.iter().enumerate() {
        let mut ipfa = vec![0u8; 32];
        ipfa[0..4].copy_from_slice(b"IPfa");
        put_u32(&mut ipfa, 4, 32);
        put_u64(&mut ipfa, 8, 0xDD00_0000_0000_0001 + idx as u64);
        put_u64(&mut ipfa, 16, pid);
        bomas.push(make_boma(0x00DA, &ipfa));
    }
    let boma_bytes: usize = bomas.iter().map(Vec::len).sum();
    let mut item = vec![0u8; 368];
    item[0..4].copy_from_slice(b"lpma");
    put_u32(&mut item, 4, 368);
    put_u32(&mut item, 8, 368 + u32::try_from(boma_bytes).unwrap());
    put_u32(&mut item, 12, u32::try_from(bomas.len()).unwrap());
    put_u32(&mut item, 16, u32::try_from(track_pids.len()).unwrap());
    put_u32(&mut item, 22, TS_2026_OCT);
    put_u64(&mut item, 30, PLAYLIST_PID);
    put_u32(&mut item, 138, TS_2026_OCT);
    item[190..192].copy_from_slice(&[1, 1]);
    for b in &bomas {
        item.extend_from_slice(b);
    }

    let mut list = vec![0u8; 92];
    list[0..4].copy_from_slice(b"lPma");
    put_u32(&mut list, 4, 92);
    put_u32(&mut list, 8, 1);
    list.extend_from_slice(&item);
    list
}

fn build_rush_musicdb(tracks: &[TrackSpec<'_>]) -> Vec<u8> {
    build_rush_musicdb_with_patch(tracks, |_, _| {})
}

fn build_rush_musicdb_with_patch(
    tracks: &[TrackSpec<'_>],
    patch: impl FnOnce(&mut [u8], &mut [u8]),
) -> Vec<u8> {
    let mut hfma = vec![0u8; 160];
    hfma[0..4].copy_from_slice(b"hfma");
    put_u32(&mut hfma, 4, 160);
    put_u16(&mut hfma, 12, 23);
    put_u16(&mut hfma, 14, 1);
    hfma[16..25].copy_from_slice(b"1.7.0.156");
    put_u64(&mut hfma, 48, LIB_PID);
    put_u32(&mut hfma, 56, 5); // hsma_count
    put_u32(&mut hfma, 60, 20);
    put_u32(&mut hfma, 68, u32::try_from(tracks.len()).unwrap());
    put_u32(&mut hfma, 72, 1); // playlist_count
    put_u32(&mut hfma, 76, 1); // album_count
    put_u32(&mut hfma, 80, 1); // artist_count
    put_u32(&mut hfma, 84, 102_400);
    put_i32(&mut hfma, 88, -10_800);
    put_u32(&mut hfma, 100, TS_2026_OCT);

    let mut plma = vec![0u8; 160];
    plma[0..4].copy_from_slice(b"plma");
    put_u32(&mut plma, 4, 160);
    put_u64(&mut plma, 58, LIB_PID);

    patch(&mut hfma, &mut plma);

    let mut track_list = vec![0u8; 92];
    track_list[0..4].copy_from_slice(b"ltma");
    put_u32(&mut track_list, 4, 92);
    put_u32(&mut track_list, 8, u32::try_from(tracks.len()).unwrap());
    let mut track_pids = Vec::with_capacity(tracks.len());
    for spec in tracks {
        track_list.extend_from_slice(&make_track_item(spec));
        track_pids.push(spec.pid);
    }

    let mut raw = hfma;
    raw.extend_from_slice(&wrap_hsma(6, &plma));
    raw.extend_from_slice(&wrap_hsma(4, &make_album_list()));
    raw.extend_from_slice(&wrap_hsma(5, &make_artist_list()));
    raw.extend_from_slice(&wrap_hsma(1, &track_list));
    raw.extend_from_slice(&wrap_hsma(2, &make_playlist_list(&track_pids)));
    compress_and_encrypt_bytes(&raw, DEFAULT_MUSICDB_KEY).expect("encrypt synthetic Rush musicdb")
}

fn baseline_tracks() -> Vec<TrackSpec<'static>> {
    vec![
        TrackSpec {
            pid: TRACK_TOM_SAWYER,
            counter: 10,
            title: "Tom Sawyer",
            track_no: 1,
            duration_ms: 274_000,
            plays: 5,
        },
        TrackSpec {
            pid: TRACK_LIMELIGHT,
            counter: 11,
            title: "Limelight",
            track_no: 4,
            duration_ms: 260_000,
            plays: 2,
        },
    ]
}

fn run_musicdb(args: &[&str]) -> std::process::Output {
    let out = Command::new(env!("CARGO_BIN_EXE_musicdb"))
        .args(args)
        .output()
        .expect("spawn musicdb binary");
    assert!(
        out.status.success(),
        "musicdb {args:?} failed ({}): {}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

#[test]
fn cli_info_decrypt_and_sanity_check_end_to_end() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("Library.musicdb");
    std::fs::write(&db_path, build_rush_musicdb(&baseline_tracks())).unwrap();
    let db_str = db_path.to_str().unwrap();

    // `musicdb info`
    let info_out = run_musicdb(&["info", db_str]);
    let info_text = String::from_utf8_lossy(&info_out.stdout);
    assert!(info_text.contains("23.1"));
    assert!(info_text.contains("1.7.0.156"));
    assert!(info_text.contains("2112000000000001"));
    assert!(info_text.contains("Encrypted File Size   :"));
    assert!(info_text.contains("Cloud Library State   : NeverSynced"));
    assert!(info_text.contains("Accounts Present      : active=no, cloud=no, store=no"));

    // `musicdb decrypt` and `musicdb encrypt` with `-i` / `-o` and no-clobber
    let raw_out_path = dir.path().join("decrypted.bin");
    run_musicdb(&[
        "decrypt",
        "-i",
        db_str,
        "-o",
        raw_out_path.to_str().unwrap(),
    ]);
    let decrypted = std::fs::read(&raw_out_path).unwrap();
    assert!(decrypted.starts_with(b"hfma"));
    assert_eq!(decrypted, load_raw_musicdb(&db_path).unwrap());

    let clobber_decrypt = run_musicdb_raw(&[
        "decrypt",
        "-i",
        db_str,
        "-o",
        raw_out_path.to_str().unwrap(),
    ]);
    assert!(
        !clobber_decrypt.status.success(),
        "decrypt must refuse to overwrite existing file"
    );

    let reencrypted_path = dir.path().join("reencrypted.musicdb");
    run_musicdb(&[
        "encrypt",
        "-i",
        raw_out_path.to_str().unwrap(),
        "-o",
        reencrypted_path.to_str().unwrap(),
    ]);
    assert_eq!(std::fs::read(&reencrypted_path).unwrap(), std::fs::read(&db_path).unwrap());

    let clobber_encrypt = run_musicdb_raw(&[
        "encrypt",
        "-i",
        raw_out_path.to_str().unwrap(),
        "-o",
        reencrypted_path.to_str().unwrap(),
    ]);
    assert!(
        !clobber_encrypt.status.success(),
        "encrypt must refuse to overwrite existing file"
    );

    // `musicdb sanity-check` (text + JSON + category filter)
    let sanity_text_out = run_musicdb(&["sanity-check", db_str, "--now", "2026-11-22T00:00:00Z"]);
    assert!(
        String::from_utf8_lossy(&sanity_text_out.stdout).contains("0 warnings"),
        "expected summary header in sanity-check text output"
    );

    let sanity_json_out = run_musicdb(&[
        "sanity-check",
        db_str,
        "--include-info",
        "--now",
        "2026-11-22T00:00:00Z",
        "--json",
    ]);
    let sanity_json: Value = serde_json::from_slice(&sanity_json_out.stdout).unwrap();
    assert_eq!(sanity_json["total_warnings"], 0);
    assert_eq!(sanity_json["total_info"], 0);
}

#[test]
fn cli_info_surfaces_cloud_state_and_redacts_account_ids() {
    let active_dsid: u64 = 2_112_198_100_001;
    let cloud_dsid: u64 = 2_112_198_100_002;
    let bytes = build_rush_musicdb_with_patch(&baseline_tracks(), |hfma, plma| {
        put_u64(hfma, 92, active_dsid);
        put_u32(plma, 12, 1); // CloudLibraryState::Enabled
        put_u64(plma, 46, cloud_dsid);
        put_u64(plma, 104, 0);
    });
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("Library.musicdb");
    std::fs::write(&db_path, &bytes).unwrap();

    let info_out = run_musicdb(&["info", db_path.to_str().unwrap()]);
    let info_text = String::from_utf8_lossy(&info_out.stdout);

    assert!(
        info_text.contains(&format!("Encrypted File Size   : {} bytes", bytes.len())),
        "expected exact encrypted file size in info output:\n{info_text}"
    );
    assert!(info_text.contains("Cloud Library State   : Enabled"));
    assert!(info_text.contains("Accounts Present      : active=yes, cloud=yes, store=no"));

    for dsid in [active_dsid, cloud_dsid] {
        assert!(!info_text.contains(&dsid.to_string()));
        assert!(!info_text.contains(&format!("{dsid:X}")));
        assert!(!info_text.contains(&format!("{dsid:x}")));
    }
}

#[test]
fn cli_export_json_and_sqlite_end_to_end() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("Library.musicdb");
    std::fs::write(&db_path, build_rush_musicdb(&baseline_tracks())).unwrap();
    let db_str = db_path.to_str().unwrap();

    // `musicdb export-json` to stdout, --compact, and to file
    let json_stdout = run_musicdb(&["export-json", db_str]);
    let exported: Value = serde_json::from_slice(&json_stdout.stdout).unwrap();
    assert_eq!(exported["schema_version"], musicdb::EXPORT_SCHEMA_VERSION);
    assert_eq!(exported["library_metadata"]["app_version"], "1.7.0.156");
    assert_eq!(exported["tracks"].as_array().unwrap().len(), 2);
    assert_eq!(exported["tracks"][0]["title"], "Tom Sawyer");
    assert_eq!(exported["albums"][0]["title"], "Moving Pictures");
    assert_eq!(exported["artists"][0]["name"], "Rush");
    assert_eq!(exported["playlists"][0]["name"], "Rush: Studio");
    assert_eq!(exported["playlist_items"].as_array().unwrap().len(), 2);

    let compact_stdout = run_musicdb(&["export-json", db_str, "--compact"]);
    let compact_text = String::from_utf8(compact_stdout.stdout).unwrap();
    assert_eq!(compact_text.lines().count(), 1);
    let compact_val: Value = serde_json::from_str(&compact_text).unwrap();
    assert_eq!(compact_val, exported);

    let json_file = dir.path().join("rush.json");
    run_musicdb(&["export-json", db_str, "-o", json_file.to_str().unwrap()]);
    let file_json: Value = serde_json::from_slice(&std::fs::read(&json_file).unwrap()).unwrap();
    assert_eq!(file_json["tracks"][1]["title"], "Limelight");

    // `musicdb export-sqlite`
    let sqlite_path = dir.path().join("rush.sqlite");
    run_musicdb(&["export-sqlite", db_str, sqlite_path.to_str().unwrap()]);
    let conn = rusqlite::Connection::open(&sqlite_path).unwrap();
    let user_version: i32 = conn.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
    assert_eq!(user_version, musicdb::EXPORT_SCHEMA_VERSION);
    let track_count: i64 = conn
        .query_row("SELECT COUNT(*) FROM tracks", [], |r| r.get(0))
        .unwrap();
    let playlist_item_count: i64 = conn
        .query_row("SELECT COUNT(*) FROM playlist_items", [], |r| r.get(0))
        .unwrap();
    let first_title: String = conn
        .query_row("SELECT title FROM tracks WHERE persistent_id = '2112000000000010'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(track_count, 2);
    assert_eq!(playlist_item_count, 2);
    assert_eq!(first_title, "Tom Sawyer");

    // `musicdb dump-raw` to stdout, --compact, and to file with lossless byte round-trip
    let dump_stdout = run_musicdb(&["dump-raw", db_str]);
    let dump_text = String::from_utf8(dump_stdout.stdout).unwrap();
    let dump_val: Value = serde_json::from_str(&dump_text).unwrap();
    assert!(
        dump_val["outer_header"]["version_bytes"]
            .as_str()
            .is_some_and(|s| s.len() == 64)
    );
    let roundtripped = musicdb::RawLibraryFile::from_json_str(&dump_text).unwrap();
    assert_eq!(roundtripped.to_raw_bytes().unwrap(), load_raw_musicdb(&db_path).unwrap());

    let dump_compact = run_musicdb(&["dump-raw", db_str, "--compact"]);
    let dump_compact_text = String::from_utf8(dump_compact.stdout).unwrap();
    assert_eq!(dump_compact_text.lines().count(), 1);
    assert_eq!(serde_json::from_str::<Value>(&dump_compact_text).unwrap(), dump_val);

    let dump_stdout_flag = run_musicdb(&["dump-raw", db_str, "--stdout"]);
    assert_eq!(String::from_utf8(dump_stdout_flag.stdout).unwrap(), dump_text);

    let raw_json_file = dir.path().join("rush_raw.json");
    run_musicdb(&["dump-raw", db_str, "-o", raw_json_file.to_str().unwrap()]);
    let raw_file_text = std::fs::read_to_string(&raw_json_file).unwrap();
    assert_eq!(
        musicdb::RawLibraryFile::from_json_str(&raw_file_text)
            .unwrap()
            .to_raw_bytes()
            .unwrap(),
        load_raw_musicdb(&db_path).unwrap()
    );
}

#[test]
fn cli_export_xml_end_to_end() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("Library.musicdb");
    std::fs::write(&db_path, build_rush_musicdb(&baseline_tracks())).unwrap();
    let db_str = db_path.to_str().unwrap();

    // `musicdb export-xml` to stdout, -o file, xml-check roundtrip, options, and no-clobber
    let xml_stdout = run_musicdb(&["export-xml", db_str]);
    let xml_val = plist::Value::from_reader_xml(xml_stdout.stdout.as_slice()).unwrap();
    let xml_root = xml_val.as_dictionary().unwrap();
    assert_eq!(
        xml_root
            .get("Tracks")
            .and_then(plist::Value::as_dictionary)
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        xml_root
            .get("Playlists")
            .and_then(plist::Value::as_array)
            .unwrap()
            .len(),
        1
    );

    let xml_file = dir.path().join("iTunes Music Library.xml");
    let xml_file_str = xml_file.to_str().unwrap();
    run_musicdb(&["export-xml", db_str, "-o", xml_file_str]);
    assert!(
        !run_musicdb_raw(&["export-xml", db_str, "-o", xml_file_str])
            .status
            .success()
    );

    // Exported XML must round-trip cleanly through `musicdb xml-check`
    let xml_check = run_musicdb(&["xml-check", db_str, xml_file_str, "--json"]);
    let xml_report: Value = serde_json::from_slice(&xml_check.stdout).unwrap();
    assert_eq!(xml_report["xml_track_count"], 2);
    assert_eq!(xml_report["musicdb_track_count"], 2);
    assert_eq!(xml_report["matched_by_persistent_id"], 2);
    for (field, counts) in xml_report["field_match_counts"].as_object().unwrap() {
        let pair = counts.as_array().unwrap();
        assert_eq!(pair[0], pair[1], "xml-check field mismatch on {field}");
    }

    // Location rewrite + filter flags
    let media_xml = run_musicdb(&["export-xml", db_str, "--media-root", "/srv/music"]);
    let media_val = plist::Value::from_reader_xml(media_xml.stdout.as_slice()).unwrap();
    assert_eq!(
        media_val
            .as_dictionary()
            .unwrap()
            .get("Music Folder")
            .and_then(plist::Value::as_string),
        Some("file://localhost/srv/music/")
    );

    let local_xml = run_musicdb(&["export-xml", db_str, "--local-only", "--no-smart-data"]);
    assert!(plist::Value::from_reader_xml(local_xml.stdout.as_slice()).is_ok());

    // Conflicting rewrite flags must be rejected by clap
    assert!(
        !run_musicdb_raw(&[
            "export-xml",
            db_str,
            "--media-root",
            "/srv/music",
            "--rebase-root",
            "/mnt/win",
        ])
        .status
        .success()
    );
}

fn assert_non_destructive_enrichment(
    raw: &Value,
    enriched: &Value,
    rule_fields: &std::collections::HashSet<&str>,
    path: &str,
) {
    match (raw, enriched) {
        (Value::Object(raw_map), Value::Object(enr_map)) => {
            assert_eq!(raw_map.len(), enr_map.len(), "object key count changed at {path}");
            for (k, raw_v) in raw_map {
                let enr_v = enr_map
                    .get(k)
                    .unwrap_or_else(|| panic!("enrichment dropped key `{k}` at {path}"));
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
                    assert_non_destructive_enrichment(
                        raw_v,
                        enr_v,
                        rule_fields,
                        &format!("{path}.{k}"),
                    );
                }
            }
        }
        (Value::Array(raw_arr), Value::Array(enr_arr)) => {
            assert_eq!(raw_arr.len(), enr_arr.len(), "array length changed at {path}");
            for (idx, (rv, ev)) in raw_arr.iter().zip(enr_arr.iter()).enumerate() {
                assert_non_destructive_enrichment(rv, ev, rule_fields, &format!("{path}[{idx}]"));
            }
        }
        _ => assert_eq!(raw, enriched, "untouched raw value modified at {path}"),
    }
}

fn tool_available(cmd: &str) -> bool {
    Command::new(cmd)
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

fn run_checked_output(cmd: &str, args: &[&str]) -> String {
    let out = Command::new(cmd)
        .args(args)
        .output()
        .unwrap_or_else(|e| panic!("run {cmd}: {e}"));
    assert!(
        out.status.success(),
        "{cmd} {:?} failed:\n{}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn run_enrichment_smoke_checks(
    dir: &std::path::Path,
    sym_file: &std::path::Path,
    raw_file: &std::path::Path,
    rule_fields: &std::collections::HashSet<&str>,
) {
    let raw_val: Value = serde_json::from_str(&std::fs::read_to_string(raw_file).unwrap()).unwrap();
    let sym_s = sym_file.to_str().unwrap();
    let raw_s = raw_file.to_str().unwrap();

    let jq_script_file = dir.join("enrich-raw.jq");
    run_musicdb(&[
        "scripts",
        "enrich-raw.jq",
        "-o",
        jq_script_file.to_str().unwrap(),
    ]);
    let py_script_file = dir.join("enrich-raw.py");
    run_musicdb(&[
        "scripts",
        "enrich-raw.py",
        "-o",
        py_script_file.to_str().unwrap(),
    ]);

    let jq_enriched = tool_available("jq").then(|| {
        let text = run_checked_output(
            "jq",
            &[
                "--slurpfile",
                "sym",
                sym_s,
                "-f",
                jq_script_file.to_str().unwrap(),
                raw_s,
            ],
        );
        // Original wire field order is preserved (no key reordering)
        let trimmed_lines: Vec<&str> = text.lines().map(str::trim).collect();
        assert!(
            trimmed_lines
                .windows(2)
                .any(|w| w[0] == "{" && w[1] == "\"header_size\": 20,"),
            "expected boma objects to preserve original key order"
        );
        let val: Value = serde_json::from_str(&text).unwrap();
        assert_non_destructive_enrichment(&raw_val, &val, rule_fields, "$");
        assert_enriched_rush_assertions(&val);
        (text, val)
    });

    if tool_available("uv") {
        run_python_enrichment_checks(
            dir,
            sym_s,
            raw_file,
            &py_script_file,
            &raw_val,
            rule_fields,
            jq_enriched,
        );
    }
}

fn run_python_enrichment_checks(
    dir: &std::path::Path,
    sym_s: &str,
    raw_file: &std::path::Path,
    py_script_file: &std::path::Path,
    raw_val: &Value,
    rule_fields: &std::collections::HashSet<&str>,
    jq_enriched: Option<(String, Value)>,
) {
    let raw_s = raw_file.to_str().unwrap();
    let out_file = dir.join("enriched.json");
    let py_s = py_script_file.to_str().unwrap();
    run_checked_output(
        "uv",
        &[
            "run",
            py_s,
            "--symbols",
            sym_s,
            "-i",
            raw_s,
            "-o",
            out_file.to_str().unwrap(),
        ],
    );
    let py_text = std::fs::read_to_string(&out_file).unwrap();
    let py_val: Value = serde_json::from_str(&py_text).unwrap();
    assert_non_destructive_enrichment(raw_val, &py_val, rule_fields, "$");
    assert_enriched_rush_assertions(&py_val);
    if let Some((jq_text, jq_val)) = jq_enriched {
        assert_eq!(py_val, jq_val, "jq and python enrichment outputs diverged");
        assert_eq!(py_text, jq_text, "jq and python key ordering/formatting diverged");
    }

    // Refuses to clobber any existing output file (input or previously created output)
    for existing in [raw_s, out_file.to_str().unwrap()] {
        let overwrite = Command::new("uv")
            .args(["run", py_s, "--symbols", sym_s, "-i", raw_s, "-o", existing])
            .output()
            .expect("run uv overwrite guard");
        assert!(!overwrite.status.success(), "must refuse overwriting {existing}");
    }

    // Requires explicit --stdout / -o (no implicit stdout when standalone)
    let missing_out = Command::new("uv")
        .args(["run", py_s, "--symbols", sym_s, "-i", raw_s])
        .output()
        .expect("run uv missing output");
    assert!(!missing_out.status.success(), "must require -o or --stdout");

    // Pipe mode via --stdin --stdout
    let raw_bytes = std::fs::read(raw_file).unwrap();
    let piped = run_cmd_with_stdin(
        "uv",
        &["run", py_s, "--symbols", sym_s, "--stdin", "--stdout"],
        &raw_bytes,
    );
    assert!(
        piped.status.success(),
        "uv pipe mode failed: {}",
        String::from_utf8_lossy(&piped.stderr)
    );
    assert_eq!(String::from_utf8(piped.stdout).unwrap(), py_text);

    // `musicdb ingest-raw` must reject enriched JSON cleanly
    let bad_ingest_out = dir.join("should-not-exist.bin");
    let ingest_enriched = run_musicdb_raw(&[
        "ingest-raw",
        "-i",
        out_file.to_str().unwrap(),
        "-o",
        bad_ingest_out.to_str().unwrap(),
    ]);
    assert!(!ingest_enriched.status.success(), "ingest-raw must reject enriched JSON");
    assert!(!bad_ingest_out.exists(), "failed ingest-raw must not create output file");
}

#[test]
fn cli_dump_raw_symbols_and_enrichment_scripts_end_to_end() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("Library.musicdb");
    std::fs::write(&db_path, build_rush_musicdb(&baseline_tracks())).unwrap();

    // Verify `--symbols` JSON catalog and compact/file outputs
    let sym_out = run_musicdb(&["dump-raw", "--symbols"]);
    let sym_text = String::from_utf8(sym_out.stdout).unwrap();
    let sym_val: Value = serde_json::from_str(&sym_text).unwrap();
    assert_eq!(sym_val["schema_version"], 1);
    assert_eq!(
        sym_val["enums"]["boma_subtype"]["54"],
        "0x0036 PlistArtwork (plist_artwork) [54]"
    );
    assert_eq!(sym_val["enums"]["section_kind"]["1"], "0x01 TrackList [1]");

    let rule_fields: std::collections::HashSet<&str> = sym_val["field_rules"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["field"].as_str().unwrap())
        .collect();

    let sym_compact = run_musicdb(&["dump-raw", "--symbols", "--compact"]);
    assert_eq!(String::from_utf8(sym_compact.stdout).unwrap().lines().count(), 1);

    let sym_file = dir.path().join("symbols.json");
    run_musicdb(&["dump-raw", "--symbols", "-o", sym_file.to_str().unwrap()]);
    assert_eq!(
        serde_json::from_str::<Value>(&std::fs::read_to_string(&sym_file).unwrap()).unwrap(),
        sym_val
    );

    // Verify embedded scripts match checked-in scripts/ files byte-for-byte via `musicdb scripts`
    let jq_out = run_musicdb(&["scripts", "enrich-raw.jq"]);
    assert_eq!(
        String::from_utf8(jq_out.stdout).unwrap(),
        include_str!("../scripts/enrich-raw.jq")
    );
    let py_out = run_musicdb(&["scripts", "enrich-raw.py"]);
    assert_eq!(
        String::from_utf8(py_out.stdout).unwrap(),
        include_str!("../scripts/enrich-raw.py")
    );

    let raw_file = dir.path().join("rush_raw.json");
    run_musicdb(&[
        "dump-raw",
        db_path.to_str().unwrap(),
        "-o",
        raw_file.to_str().unwrap(),
    ]);
    run_enrichment_smoke_checks(dir.path(), &sym_file, &raw_file, &rule_fields);
}

fn assert_enriched_rush_assertions(val: &Value) {
    let sections = val["sections"].as_array().expect("sections array");
    let track_sec = sections
        .iter()
        .find(|s| s["header"]["section_kind"] == "0x01 TrackList [1]")
        .expect("TrackList section");

    let first_track = &track_sec["child"]["TrackList"]["tracks"][0];
    assert!(first_track["header"]["cloud_status"].is_string());
    assert!(first_track["header"]["media_kind"].is_string());
    assert!(first_track["header"]["audio_traits"].is_string());
    assert!(first_track["header"]["suggestion_flag"].is_string());

    let title_boma = first_track["bomas"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["subtype"] == "0x0002 Title (title) [2]")
        .expect("title boma");
    assert!(
        title_boma["payload"]["StringSection"]["raw_string_bytes"].is_string(),
        "raw_string_bytes must remain intact"
    );
}

#[test]
fn cli_query_track_and_query_playlist_end_to_end() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("Library.musicdb");
    std::fs::write(&db_path, build_rush_musicdb(&baseline_tracks())).unwrap();
    let db_str = db_path.to_str().unwrap();

    // `musicdb query-track` by substring and by Persistent ID
    let by_name = run_musicdb(&["query-track", db_str, "sawyer", "--json"]);
    let by_name_json: Value = serde_json::from_slice(&by_name.stdout).unwrap();
    assert_eq!(by_name_json.as_array().unwrap().len(), 1);
    assert_eq!(by_name_json[0]["title"], "Tom Sawyer");

    let by_pid = run_musicdb(&["query-track", db_str, "2112000000000011", "--json"]);
    let by_pid_json: Value = serde_json::from_slice(&by_pid.stdout).unwrap();
    assert_eq!(by_pid_json.as_array().unwrap().len(), 1);
    assert_eq!(by_pid_json[0]["title"], "Limelight");

    // `musicdb query-playlist` list all + case-insensitive substring fallback
    let list_out = run_musicdb(&["query-playlist", db_str, "--json"]);
    let list_json: Value = serde_json::from_slice(&list_out.stdout).unwrap();
    assert_eq!(list_json.as_array().unwrap().len(), 1);
    assert_eq!(list_json[0]["name"], "Rush: Studio");

    let by_sub = run_musicdb(&["query-playlist", db_str, "studio", "--json"]);
    let by_sub_json: Value = serde_json::from_slice(&by_sub.stdout).unwrap();
    assert_eq!(by_sub_json["name"], "Rush: Studio");
    assert_eq!(by_sub_json["track_persistent_ids"].as_array().unwrap().len(), 2);
}

#[test]
fn cli_diff_and_unknowns_end_to_end() {
    let dir = tempfile::tempdir().unwrap();
    let db_a = dir.path().join("Library_A.musicdb");
    let db_b = dir.path().join("Library_B.musicdb");

    let tracks_a = baseline_tracks();
    let mut tracks_b = baseline_tracks();
    tracks_b[0].plays = 6;
    tracks_b.push(TrackSpec {
        pid: TRACK_YYZ,
        counter: 12,
        title: "YYZ",
        track_no: 3,
        duration_ms: 266_000,
        plays: 1,
    });

    std::fs::write(&db_a, build_rush_musicdb(&tracks_a)).unwrap();
    std::fs::write(&db_b, build_rush_musicdb(&tracks_b)).unwrap();

    // `musicdb diff --json`
    let diff_out = run_musicdb(&[
        "diff",
        db_a.to_str().unwrap(),
        db_b.to_str().unwrap(),
        "--json",
    ]);
    let diff_json: Value = serde_json::from_slice(&diff_out.stdout).unwrap();
    assert_eq!(diff_json["tracks_in_a"], 2);
    assert_eq!(diff_json["tracks_in_b"], 3);
    assert_eq!(diff_json["common_tracks"], 2);
    assert_eq!(diff_json["added_tracks"].as_array().unwrap().len(), 1);
    assert!(diff_json["added_tracks"][0].as_str().unwrap().contains("YYZ"));
    assert_eq!(diff_json["sample_track_diffs"].as_array().unwrap().len(), 1);

    // `musicdb unknowns --json`
    let unk_out = run_musicdb(&["unknowns", db_b.to_str().unwrap(), "--json"]);
    let unk_json: Value = serde_json::from_slice(&unk_out.stdout).unwrap();
    assert_eq!(unk_json["global_counter_analysis"]["album_count"], 1);
    assert_eq!(unk_json["global_counter_analysis"]["artist_count"], 1);
}

#[test]
fn cli_version_matches_cargo_pkg_version() {
    let out = run_musicdb(&["--version"]);
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert_eq!(stdout.trim(), format!("musicdb {}", env!("CARGO_PKG_VERSION")));
}

fn run_musicdb_raw(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_musicdb"))
        .args(args)
        .output()
        .expect("spawn musicdb binary")
}

#[test]
fn cli_plist_reads_xml_and_binary_plists() {
    let dir = tempfile::tempdir().unwrap();
    let xml_path = dir.path().join("Preferences.plist");
    let bin_path = dir.path().join("Songs.plist");

    let mut dict = plist::Dictionary::new();
    dict.insert("FavoriteBand".to_string(), plist::Value::String("Rush".to_string()));
    dict.insert("AlbumYear".to_string(), plist::Value::Integer(1981u64.into()));
    let val = plist::Value::Dictionary(dict);
    val.to_file_xml(&xml_path).unwrap();
    val.to_file_binary(&bin_path).unwrap();

    for path in [&xml_path, &bin_path] {
        let out = run_musicdb(&["plist", path.to_str().unwrap()]);
        let stdout = String::from_utf8(out.stdout).unwrap();
        assert!(stdout.contains("FavoriteBand"), "stdout={stdout}");
        assert!(stdout.contains("Rush"), "stdout={stdout}");
        assert!(stdout.contains("1981"), "stdout={stdout}");
    }
}

#[test]
fn cli_xml_check_matches_synthetic_rush_library() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("Library.musicdb");
    let xml_path = dir.path().join("iTunes Music Library.xml");

    std::fs::write(&db_path, build_rush_musicdb(&baseline_tracks())).unwrap();
    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple Computer//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Tracks</key>
  <dict>
    <key>10</key>
    <dict>
      <key>Persistent ID</key><string>2112000000000010</string>
      <key>Name</key><string>Tom Sawyer</string>
      <key>Artist</key><string>Rush</string>
      <key>Album</key><string>Moving Pictures</string>
      <key>Track Number</key><integer>1</integer>
      <key>Total Time</key><integer>273000</integer>
      <key>Play Count</key><integer>5</integer>
    </dict>
    <key>11</key>
    <dict>
      <key>Persistent ID</key><string>2112000000000011</string>
      <key>Name</key><string>Limelight</string>
      <key>Artist</key><string>Rush</string>
      <key>Album</key><string>Moving Pictures</string>
      <key>Track Number</key><integer>2</integer>
      <key>Total Time</key><integer>259000</integer>
      <key>Play Count</key><integer>3</integer>
    </dict>
  </dict>
</dict>
</plist>
"#;
    std::fs::write(&xml_path, xml).unwrap();

    let text_out = run_musicdb(&[
        "xml-check",
        db_path.to_str().unwrap(),
        xml_path.to_str().unwrap(),
    ]);
    let text = String::from_utf8(text_out.stdout).unwrap();
    assert!(text.contains("Tracks in XML             : 2"), "text={text}");
    assert!(text.contains("Matched by Persistent ID  : 2"), "text={text}");

    let json_out = run_musicdb(&[
        "xml-check",
        db_path.to_str().unwrap(),
        xml_path.to_str().unwrap(),
        "--json",
    ]);
    let json: Value = serde_json::from_slice(&json_out.stdout).unwrap();
    assert_eq!(json["xml_track_count"], 2);
    assert_eq!(json["musicdb_track_count"], 2);
    assert_eq!(json["matched_by_persistent_id"], 2);
    assert_eq!(json["field_match_counts"]["Name (title)"], serde_json::json!([2, 2]));
    assert_eq!(json["field_match_counts"]["Artist"], serde_json::json!([2, 2]));
    assert_eq!(json["field_match_counts"]["Album"], serde_json::json!([2, 2]));
}

#[test]
fn cli_malformed_and_missing_inputs_return_nonzero_without_panicking() {
    let dir = tempfile::tempdir().unwrap();
    let bad_db = dir.path().join("corrupt.musicdb");
    let bad_plist = dir.path().join("corrupt.plist");
    let missing = dir.path().join("does-not-exist.musicdb");

    std::fs::write(&bad_db, b"hfma\x00\x00truncated_garbage").unwrap();
    std::fs::write(&bad_plist, b"not a valid xml or binary plist").unwrap();

    let bad_db_s = bad_db.to_str().unwrap();
    let bad_plist_s = bad_plist.to_str().unwrap();
    let missing_s = missing.to_str().unwrap();

    for args in [
        vec!["info", bad_db_s],
        vec!["info", missing_s],
        vec!["export-json", bad_db_s],
        vec!["export-xml", bad_db_s],
        vec!["dump-raw", bad_db_s],
        vec!["sanity-check", bad_db_s],
        vec!["plist", bad_plist_s],
        vec!["xml-check", bad_db_s, bad_plist_s],
    ] {
        let out = run_musicdb_raw(&args);
        assert!(!out.status.success(), "expected failure for args {args:?}, got success");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!stderr.trim().is_empty(), "empty stderr for args {args:?}");
        assert!(!stderr.contains("panicked at"), "CLI panicked for args {args:?}: {stderr}");
    }
}

fn run_cmd_with_stdin(program: &str, args: &[&str], stdin_bytes: &[u8]) -> std::process::Output {
    use std::io::Write as _;
    use std::process::Stdio;
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap_or_else(|e| panic!("spawn {program} {args:?}: {e}"));
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin_bytes)
        .expect("write stdin");
    child.wait_with_output().expect("wait child")
}

fn build_rush_musicdb_with_pid_mirrors(include_secondary: bool) -> Vec<u8> {
    let tracks = baseline_tracks();
    let mut hfma = vec![0u8; 160];
    hfma[0..4].copy_from_slice(b"hfma");
    put_u32(&mut hfma, 4, 160);
    put_u16(&mut hfma, 12, 23);
    put_u16(&mut hfma, 14, 1);
    hfma[16..25].copy_from_slice(b"1.7.0.156");
    put_u64(&mut hfma, 48, LIB_PID);
    put_u32(&mut hfma, 56, 6); // hsma_count (InnerHfma + plma + lama + lAma + ltma + lPma)
    put_u32(&mut hfma, 60, 20);
    put_u32(&mut hfma, 68, u32::try_from(tracks.len()).unwrap());
    put_u32(&mut hfma, 72, 1);
    put_u32(&mut hfma, 76, 1);
    put_u32(&mut hfma, 80, 1);
    put_u32(&mut hfma, 84, 102_400);
    put_i32(&mut hfma, 88, -10_800);
    put_u32(&mut hfma, 100, TS_2026_OCT);
    if include_secondary {
        put_u64(&mut hfma, 108, LIB_PID);
    }

    let mut inner_hfma = vec![0u8; 160];
    inner_hfma[0..4].copy_from_slice(b"hfma");
    put_u32(&mut inner_hfma, 4, 160);
    put_u16(&mut inner_hfma, 12, 23);
    put_u16(&mut inner_hfma, 14, 1);
    inner_hfma[16..25].copy_from_slice(b"1.7.0.156");
    put_u64(&mut inner_hfma, 48, LIB_PID);
    put_i32(&mut inner_hfma, 88, -10_800);
    put_u32(&mut inner_hfma, 100, TS_2026_OCT);
    if include_secondary {
        put_u64(&mut inner_hfma, 108, LIB_PID);
    }

    let mut boma_01ff_payload = vec![0u8; 44];
    put_u32(&mut boma_01ff_payload, 0, 1);
    put_u64(&mut boma_01ff_payload, 8, LIB_PID);
    if include_secondary {
        put_u64(&mut boma_01ff_payload, 16, LIB_PID);
    }
    let boma_01ff = make_boma(0x01FF, &boma_01ff_payload);

    let mut plma = vec![0u8; 160];
    plma[0..4].copy_from_slice(b"plma");
    put_u32(&mut plma, 4, 160);
    put_u32(&mut plma, 8, 1); // boma_count
    put_u64(&mut plma, 58, LIB_PID);
    if include_secondary {
        put_u64(&mut plma, 92, LIB_PID);
    }
    plma.extend_from_slice(&boma_01ff);

    let mut track_list = vec![0u8; 92];
    track_list[0..4].copy_from_slice(b"ltma");
    put_u32(&mut track_list, 4, 92);
    put_u32(&mut track_list, 8, u32::try_from(tracks.len()).unwrap());
    let mut track_pids = Vec::with_capacity(tracks.len());
    for spec in &tracks {
        track_list.extend_from_slice(&make_track_item(spec));
        track_pids.push(spec.pid);
    }

    let mut raw = hfma;
    raw.extend_from_slice(&wrap_hsma(3, &inner_hfma));
    raw.extend_from_slice(&wrap_hsma(6, &plma));
    raw.extend_from_slice(&wrap_hsma(4, &make_album_list()));
    raw.extend_from_slice(&wrap_hsma(5, &make_artist_list()));
    raw.extend_from_slice(&wrap_hsma(1, &track_list));
    raw.extend_from_slice(&wrap_hsma(2, &make_playlist_list(&track_pids)));
    compress_and_encrypt_bytes(&raw, DEFAULT_MUSICDB_KEY).expect("encrypt synthetic Rush musicdb")
}

#[test]
fn cli_scripts_subcommand_lists_extracts_aliases_and_refuses_clobber() {
    let dir = tempfile::tempdir().unwrap();

    let list_out = run_musicdb(&["scripts"]);
    let list_text = String::from_utf8(list_out.stdout).unwrap();
    for expected in [
        "enrich-raw.jq",
        "enrich-raw.py",
        "modify-persistent-id.py",
        "sqlite-schema.sql",
    ] {
        assert!(list_text.contains(expected), "scripts list missing {expected}: {list_text}");
    }

    // `docs` alias matches `scripts`
    let alias_list = run_musicdb(&["docs"]);
    assert_eq!(String::from_utf8(alias_list.stdout).unwrap(), list_text);

    let expected_scripts: &[(&str, &str)] = &[
        ("enrich-raw.jq", include_str!("../scripts/enrich-raw.jq")),
        ("enrich-raw.py", include_str!("../scripts/enrich-raw.py")),
        ("modify-persistent-id.py", include_str!("../scripts/modify-persistent-id.py")),
        ("sqlite-schema.sql", include_str!("../scripts/sqlite-schema.sql")),
    ];
    for (name, contents) in expected_scripts {
        let out = run_musicdb(&["scripts", name]);
        assert_eq!(String::from_utf8(out.stdout).unwrap(), *contents, "stdout mismatch for {name}");
    }

    let alias_out = run_musicdb(&["docs", "sqlite-schema.sql"]);
    assert_eq!(
        String::from_utf8(alias_out.stdout).unwrap(),
        include_str!("../scripts/sqlite-schema.sql")
    );

    let extracted = dir.path().join("sqlite-schema.sql");
    run_musicdb(&[
        "scripts",
        "sqlite-schema.sql",
        "-o",
        extracted.to_str().unwrap(),
    ]);
    assert_eq!(
        std::fs::read_to_string(&extracted).unwrap(),
        include_str!("../scripts/sqlite-schema.sql")
    );

    // Refuses to clobber existing output
    let clobber = run_musicdb_raw(&[
        "scripts",
        "sqlite-schema.sql",
        "-o",
        extracted.to_str().unwrap(),
    ]);
    assert!(!clobber.status.success(), "scripts -o must refuse to overwrite existing file");

    // Unknown script fails cleanly
    let unknown = run_musicdb_raw(&["scripts", "nope.txt"]);
    assert!(!unknown.status.success(), "unknown script must fail");

    // Generated shell completions advertise every embedded script filename for tab-completion
    for shell in ["bash", "zsh", "fish", "powershell"] {
        let comp = run_musicdb(&["completions", shell]);
        let script = String::from_utf8(comp.stdout).unwrap();
        for (name, _) in expected_scripts {
            assert!(
                script.contains(name),
                "`musicdb completions {shell}` missing embedded script {name:?}"
            );
        }
    }
}

#[test]
fn cli_ingest_raw_roundtrip_and_no_clobber() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("Library.musicdb");
    let orig_encrypted = build_rush_musicdb(&baseline_tracks());
    std::fs::write(&db_path, &orig_encrypted).unwrap();
    let orig_raw = load_raw_musicdb(&db_path).unwrap();
    let db_str = db_path.to_str().unwrap();

    // `dump-raw | ingest-raw --stdin -o out.bin` produces byte-identical raw bytes
    let dumped = run_musicdb(&["dump-raw", db_str]);
    let raw_out = dir.path().join("rebuilt.bin");
    let ingest_stdin = run_cmd_with_stdin(
        env!("CARGO_BIN_EXE_musicdb"),
        &["ingest-raw", "--stdin", "-o", raw_out.to_str().unwrap()],
        &dumped.stdout,
    );
    assert!(
        ingest_stdin.status.success(),
        "ingest-raw --stdin failed: {}",
        String::from_utf8_lossy(&ingest_stdin.stderr)
    );
    assert!(
        String::from_utf8_lossy(&ingest_stdin.stderr).contains("experimental"),
        "expected experimental warning on stderr"
    );
    assert_eq!(std::fs::read(&raw_out).unwrap(), orig_raw);

    // `dump-raw -o raw.json` -> `ingest-raw -i raw.json --encrypt -o rebuilt.musicdb`
    let json_path = dir.path().join("raw.json");
    run_musicdb(&["dump-raw", db_str, "-o", json_path.to_str().unwrap()]);
    let enc_out = dir.path().join("rebuilt.musicdb");
    run_musicdb(&[
        "ingest-raw",
        "-i",
        json_path.to_str().unwrap(),
        "--encrypt",
        "-o",
        enc_out.to_str().unwrap(),
    ]);
    assert_eq!(std::fs::read(&enc_out).unwrap(), orig_encrypted);

    // Refuses to clobber existing output on ingest-raw, dump-raw -o, export-json -o, export-sqlite
    assert!(
        !run_musicdb_raw(&[
            "ingest-raw",
            "-i",
            json_path.to_str().unwrap(),
            "-o",
            raw_out.to_str().unwrap(),
        ])
        .status
        .success()
    );
    assert!(
        !run_musicdb_raw(&["dump-raw", db_str, "-o", json_path.to_str().unwrap()])
            .status
            .success()
    );
    let export_json_path = dir.path().join("export.json");
    run_musicdb(&[
        "export-json",
        db_str,
        "-o",
        export_json_path.to_str().unwrap(),
    ]);
    assert!(
        !run_musicdb_raw(&[
            "export-json",
            db_str,
            "-o",
            export_json_path.to_str().unwrap()
        ])
        .status
        .success()
    );
    let sqlite_path = dir.path().join("export.sqlite");
    run_musicdb(&["export-sqlite", db_str, sqlite_path.to_str().unwrap()]);
    assert!(
        !run_musicdb_raw(&["export-sqlite", db_str, sqlite_path.to_str().unwrap()])
            .status
            .success()
    );
}

#[test]
fn cli_ingest_raw_and_encrypt_validation_and_escape_hatch() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("Library.musicdb");
    std::fs::write(&db_path, build_rush_musicdb(&baseline_tracks())).unwrap();
    let dumped = run_musicdb(&["dump-raw", db_path.to_str().unwrap()]);

    // Rejects enriched JSON (stringified enum field) without writing output
    let mut enriched_val: Value = serde_json::from_slice(&dumped.stdout).unwrap();
    enriched_val["sections"][0]["header"]["section_kind"] =
        serde_json::json!("0x06 LibraryMaster [6]");
    let enriched_path = dir.path().join("enriched_fake.json");
    std::fs::write(&enriched_path, serde_json::to_vec(&enriched_val).unwrap()).unwrap();
    let rejected_out = dir.path().join("rejected_enriched.bin");
    let enriched_res = run_musicdb_raw(&[
        "ingest-raw",
        "-i",
        enriched_path.to_str().unwrap(),
        "-o",
        rejected_out.to_str().unwrap(),
    ]);
    assert!(!enriched_res.status.success(), "must reject enriched JSON");
    assert!(String::from_utf8_lossy(&enriched_res.stderr).contains("enriched"));
    assert!(!rejected_out.exists());

    // Rejects trailing garbage after valid JSON
    let mut trailing = dumped.stdout.clone();
    trailing.extend_from_slice(b" garbage");
    let trailing_out = dir.path().join("trailing.bin");
    let trailing_res = run_cmd_with_stdin(
        env!("CARGO_BIN_EXE_musicdb"),
        &[
            "ingest-raw",
            "--stdin",
            "-o",
            trailing_out.to_str().unwrap(),
        ],
        &trailing,
    );
    assert!(!trailing_res.status.success(), "must reject trailing data");
    assert!(!trailing_out.exists());

    // Rejects framing mismatch by default, allows with --no-validate
    let mut bad_framing: Value = serde_json::from_slice(&dumped.stdout).unwrap();
    bad_framing["outer_header"]["hsma_count"] = serde_json::json!(99);
    let bad_framing_path = dir.path().join("bad_framing.json");
    std::fs::write(&bad_framing_path, serde_json::to_vec(&bad_framing).unwrap()).unwrap();
    let bad_out = dir.path().join("bad_framing.bin");
    let bad_res = run_musicdb_raw(&[
        "ingest-raw",
        "-i",
        bad_framing_path.to_str().unwrap(),
        "-o",
        bad_out.to_str().unwrap(),
    ]);
    assert!(!bad_res.status.success(), "must reject invalid framing by default");
    assert!(String::from_utf8_lossy(&bad_res.stderr).contains("hsma_count"));
    assert!(!bad_out.exists());

    run_musicdb(&[
        "ingest-raw",
        "-i",
        bad_framing_path.to_str().unwrap(),
        "--no-validate",
        "-o",
        bad_out.to_str().unwrap(),
    ]);
    assert!(bad_out.exists());

    // `musicdb encrypt` rejects bad framing by default, allows with --no-validate
    let bad_enc = dir.path().join("bad_framing.musicdb");
    let bad_enc_res = run_musicdb_raw(&[
        "encrypt",
        "-i",
        bad_out.to_str().unwrap(),
        "-o",
        bad_enc.to_str().unwrap(),
    ]);
    assert!(!bad_enc_res.status.success(), "encrypt must reject invalid framing by default");
    assert!(!bad_enc.exists());

    run_musicdb(&[
        "encrypt",
        "-i",
        bad_out.to_str().unwrap(),
        "--no-validate",
        "-o",
        bad_enc.to_str().unwrap(),
    ]);
    assert!(bad_enc.exists());
}

fn assert_pid_mirrors(
    raw: &musicdb::RawLibraryFile,
    expected_primary: u64,
    expected_secondary: u64,
) {
    assert_eq!(raw.validate_framing(), Vec::new());
    assert_eq!(raw.outer_header.library_persistent_id, expected_primary);
    assert_eq!(raw.outer_header.itunes_library_persistent_id, expected_secondary);
    for sec in &raw.sections {
        match &sec.child {
            musicdb::sections::HsmaChild::InnerHfma(inner) => {
                assert_eq!(inner.library_persistent_id, expected_primary);
                assert_eq!(inner.itunes_library_persistent_id, expected_secondary);
            }
            musicdb::sections::HsmaChild::LibraryMaster(plma) => {
                assert_eq!(plma.header.library_persistent_id, expected_primary);
                assert_eq!(plma.header.library_persistent_id_2, expected_secondary);
                let boma_01ff = plma.bomas.iter().find(|b| b.subtype == 0x01FF).unwrap();
                let musicdb::sections::BomaPayload::Unknown { raw_bytes } = &boma_01ff.payload
                else {
                    panic!("expected Unknown payload for 0x01FF");
                };
                assert_eq!(&raw_bytes[8..16], &expected_primary.to_le_bytes());
                assert_eq!(&raw_bytes[16..24], &expected_secondary.to_le_bytes());
            }
            _ => {}
        }
    }
}

#[test]
fn cli_modify_persistent_id_migrated_pipe_end_to_end() {
    if !tool_available("uv") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let script_path = dir.path().join("modify-persistent-id.py");
    run_musicdb(&[
        "scripts",
        "modify-persistent-id.py",
        "-o",
        script_path.to_str().unwrap(),
    ]);

    let migrated_db = dir.path().join("Migrated.musicdb");
    std::fs::write(&migrated_db, build_rush_musicdb_with_pid_mirrors(true)).unwrap();
    let dumped = run_musicdb(&["dump-raw", migrated_db.to_str().unwrap()]);

    let new_pid_hex = "FEDCBA9876543210";
    let new_pid: u64 = 0xFEDC_BA98_7654_3210;
    let modified_json = run_cmd_with_stdin(
        "uv",
        &[
            "run",
            script_path.to_str().unwrap(),
            "--id",
            new_pid_hex,
            "--stdin",
            "--stdout",
        ],
        &dumped.stdout,
    );
    assert!(
        modified_json.status.success(),
        "modify-persistent-id.py pipe failed: {}",
        String::from_utf8_lossy(&modified_json.stderr)
    );

    let modified_db = dir.path().join("Migrated.modified.musicdb");
    let ingested = run_cmd_with_stdin(
        env!("CARGO_BIN_EXE_musicdb"),
        &[
            "ingest-raw",
            "--stdin",
            "--encrypt",
            "-o",
            modified_db.to_str().unwrap(),
        ],
        &modified_json.stdout,
    );
    assert!(
        ingested.status.success(),
        "ingest-raw failed: {}",
        String::from_utf8_lossy(&ingested.stderr)
    );

    let parsed = musicdb::RawLibraryFile::open(&modified_db).unwrap();
    assert_pid_mirrors(&parsed, new_pid, new_pid);

    let sanity = run_musicdb(&[
        "sanity-check",
        modified_db.to_str().unwrap(),
        "--now",
        "2026-11-22T00:00:00Z",
        "--json",
    ]);
    let sanity_val: Value = serde_json::from_slice(&sanity.stdout).unwrap();
    assert_eq!(sanity_val["total_warnings"], 0);
}

#[test]
fn cli_modify_persistent_id_fresh_file_and_guardrails() {
    if !tool_available("uv") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let script_path = dir.path().join("modify-persistent-id.py");
    run_musicdb(&[
        "scripts",
        "modify-persistent-id.py",
        "-o",
        script_path.to_str().unwrap(),
    ]);
    let script_s = script_path.to_str().unwrap();

    // Fresh library (itunes_id == 0, library_persistent_id_2 == 0, 0x01FF[16..24] == 0)
    let fresh_db = dir.path().join("Fresh.musicdb");
    std::fs::write(&fresh_db, build_rush_musicdb_with_pid_mirrors(false)).unwrap();
    let fresh_json = dir.path().join("fresh.json");
    let fresh_mod_json = dir.path().join("fresh.mod.json");
    let fresh_mod_db = dir.path().join("Fresh.modified.musicdb");
    let fresh_s = fresh_json.to_str().unwrap();
    let mod_s = fresh_mod_json.to_str().unwrap();
    let fresh_mod_db_s = fresh_mod_db.to_str().unwrap();
    run_musicdb(&["dump-raw", fresh_db.to_str().unwrap(), "-o", fresh_s]);
    run_checked_output(
        "uv",
        &[
            "run",
            script_s,
            "--id",
            "0x0123456789ABCDEF",
            "-i",
            fresh_s,
            "-o",
            mod_s,
        ],
    );
    run_musicdb(&["ingest-raw", "-i", mod_s, "--encrypt", "-o", fresh_mod_db_s]);
    let fresh_parsed = musicdb::RawLibraryFile::open(&fresh_mod_db).unwrap();
    assert_pid_mirrors(&fresh_parsed, 0x0123_4567_89AB_CDEF, 0);

    // Guardrails: refuse to clobber, require -i/--stdin & -o/--stdout, reject id=0 & enriched JSON
    let mut enriched: Value =
        serde_json::from_str(&std::fs::read_to_string(&fresh_json).unwrap()).unwrap();
    enriched["sections"][0]["header"]["section_kind"] = serde_json::json!("0x03 InnerHfma [3]");
    let enriched_path = dir.path().join("enriched.json");
    std::fs::write(&enriched_path, serde_json::to_vec(&enriched).unwrap()).unwrap();

    let enr_s = enriched_path.to_str().unwrap();
    for bad_args in [
        vec![
            "run",
            script_s,
            "--id",
            "FEDCBA9876543210",
            "-i",
            fresh_s,
            "-o",
            mod_s,
        ],
        vec!["run", script_s, "--id", "FEDCBA9876543210", "-i", fresh_s],
        vec!["run", script_s, "--id", "FEDCBA9876543210", "--stdout"],
        vec!["run", script_s, "--id", "0", "-i", fresh_s, "--stdout"],
        vec!["run", script_s, "--id", "NOTHEX", "-i", fresh_s, "--stdout"],
        vec![
            "run",
            script_s,
            "--id",
            "FEDCBA9876543210",
            "-i",
            enr_s,
            "--stdout",
        ],
    ] {
        let res = Command::new("uv").args(&bad_args).output().expect("run uv guardrail");
        assert!(!res.status.success(), "expected failure for uv {bad_args:?}");
    }
}
