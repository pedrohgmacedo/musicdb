//! Structural invariants and 1:1 DDL ↔ `LibraryExport` ↔ JSON parity tests for SQLite & JSON export.

#![cfg(feature = "sqlite")]

use std::collections::{BTreeMap, HashSet};

use musicdb::{
    Album, Artist, CloudDeletionKind, DistinguishedPlaylistKind, EXPORT_SCHEMA_VERSION,
    EqualizerPreset, Library, PendingCloudDeletion, PersistentId, Playlist, PlaylistKind,
    PlaylistViewPreferences, SmartCondition, SmartConjunction, SmartField, SmartPlaylistConfig,
    SmartRuleGroup, SmartRuleNode, SocialProfile, Track, TrackDrmInfo, TrackGaplessInfo,
    TrackVideoInfo,
};
use rusqlite::Connection;
use serde::Serialize;
use serde_json::{Value, json};

struct MasterObject {
    name: String,
    sql: String,
}

struct TableColumn {
    name: String,
    not_null: i64,
    pk: i64,
}

const EXPECTED_TABLES: &[&str] = &[
    "library_metadata",
    "songs_visible_columns",
    "albums",
    "artists",
    "tracks",
    "track_extra_strings",
    "playlists",
    "playlist_items",
    "playlist_visible_columns",
    "smart_playlist_rule_groups",
    "smart_playlist_rules",
    "social_profiles",
    "pending_cloud_deletions",
];

fn query_master_objects(conn: &Connection, sql: &str) -> Vec<MasterObject> {
    let mut stmt = conn.prepare(sql).expect("prepare sqlite_master query");
    stmt.query_map([], |row| {
        Ok(MasterObject {
            name: row.get(0)?,
            sql: row.get(1)?,
        })
    })
    .expect("query sqlite_master")
    .collect::<Result<Vec<_>, _>>()
    .expect("collect sqlite_master")
}

fn query_table_info(conn: &Connection, name: &str) -> Vec<TableColumn> {
    let mut stmt = conn
        .prepare(&format!("PRAGMA table_info(\"{name}\")"))
        .expect("prepare PRAGMA table_info");
    stmt.query_map([], |row| {
        Ok(TableColumn {
            name: row.get(1)?,
            not_null: row.get(3)?,
            pk: row.get(5)?,
        })
    })
    .expect("query PRAGMA table_info")
    .collect::<Result<Vec<_>, _>>()
    .expect("collect PRAGMA table_info")
}

fn sample_rush_track(album_pid: PersistentId, artist_pid: PersistentId) -> Track {
    let mut extra_strings = BTreeMap::new();
    extra_strings.insert("0x002B".to_owned(), "2011 Remaster".to_owned());
    extra_strings.insert("0x0041".to_owned(), "Mercury Records".to_owned());

    let mut gapless = TrackGaplessInfo::default();
    gapless.encoder_delay = 2112;
    gapless.encoder_padding = 576;
    gapless.flags = 1;
    gapless.total_samples = 10_804_500;

    let mut drm = TrackDrmInfo::default();
    drm.account_id = Some(2_112_198_100_001);
    drm.platform = 1;
    drm.version_restrictions = 0x0701_0100;

    let mut video = TrackVideoInfo::default();
    video.width = 1920;
    video.height = 1080;
    video.codec_fourcc = Some("avc1".to_owned());

    let mut track = Track::default();
    track.persistent_id = PersistentId::new(0x2112_0000_0000_0010);
    track.title = Some("Tom Sawyer".to_owned());
    track.album = Some("Moving Pictures".to_owned());
    track.artist = Some("Rush".to_owned());
    track.genre = Some("Progressive Rock".to_owned());
    track.duration_ms = Some(274_000);
    track.year = 1981;
    track.album_persistent_id = Some(album_pid);
    track.artist_persistent_id = Some(artist_pid);
    track.equalizer_preset = Some(EqualizerPreset::from("#!#116#!#"));
    track.gapless = Some(gapless);
    track.drm = Some(drm);
    track.video_info = Some(video);
    track.extra_strings = extra_strings;
    track
}

fn sample_rush_playlist(track_pid: PersistentId) -> Playlist {
    let cond: SmartCondition = serde_json::from_value(json!({
        "field": "Artist",
        "operator": "Contains",
        "comparison_raw": 0x0100_0002u32,
        "value": { "value_type": "Text", "text": "Rush" },
        "description": "Artist contains \"Rush\""
    }))
    .expect("construct SmartCondition");

    let mut rule_group = SmartRuleGroup::default();
    rule_group.conjunction = SmartConjunction::All;
    rule_group.rules = vec![SmartRuleNode::Condition(cond)];

    let mut smart = SmartPlaylistConfig::default();
    smart.live_updating = true;
    smart.match_rules = true;
    smart.rule_group = Some(rule_group);

    let mut pl_vp = PlaylistViewPreferences::default();
    pl_vp.view_as = Some("playlist".to_owned());
    pl_vp.sort_field = Some("Track Number".to_owned());
    pl_vp.sort_ascending = Some(true);
    pl_vp.visible_columns = vec!["Name".to_owned(), "Time".to_owned()];

    let mut playlist = Playlist::default();
    playlist.persistent_id = PersistentId::new(0xCC00_0000_0000_0001);
    playlist.name = Some("Rush: Studio".to_owned());
    playlist.kind = PlaylistKind::Smart;
    playlist.is_smart = true;
    playlist.track_persistent_ids = vec![track_pid];
    playlist.smart_playlist = Some(smart);
    playlist.view_preferences = Some(pl_vp);
    playlist
}

fn populated_rush_library() -> Library {
    let mut songs_vp = PlaylistViewPreferences::default();
    songs_vp.view_as = Some("songs".to_owned());
    songs_vp.sort_field = Some("Artist".to_owned());
    songs_vp.sort_ascending = Some(true);
    songs_vp.visible_columns = vec!["Name".to_owned(), "Artist".to_owned(), "Album".to_owned()];

    let mut album = Album::default();
    album.persistent_id = PersistentId::new(0xAA00_0000_0000_0001);
    album.title = Some("Moving Pictures".to_owned());
    album.artist = Some("Rush".to_owned());
    album.catalog_genre = Some("Rock".to_owned());

    let mut artist = Artist::default();
    artist.persistent_id = PersistentId::new(0xBB00_0000_0000_0001);
    artist.name = Some("Rush".to_owned());

    let track = sample_rush_track(album.persistent_id, artist.persistent_id);
    let playlist = sample_rush_playlist(track.persistent_id);

    let mut profile = SocialProfile::default();
    profile.persistent_id = PersistentId::new(0xDD00_0000_0000_0001);
    profile.name = Some("Geddy Lee".to_owned());
    profile.handle = Some("@geddy".to_owned());

    let mut deletion = PendingCloudDeletion::default();
    deletion.cloud_saga_id = 2112;
    deletion.kind = CloudDeletionKind::FullLibraryDeletion;

    let mut lib = Library::default();
    lib.metadata.persistent_id = PersistentId::new(0x2112_0000_0000_0001);
    lib.metadata.app_version = "1.7.0.156".to_owned();
    lib.metadata.format_major_version = 23;
    lib.metadata.format_minor_version = 1;
    lib.metadata.songs_view_preferences = Some(songs_vp);
    lib.albums = vec![album];
    lib.artists = vec![artist];
    lib.tracks = vec![track];
    lib.playlists = vec![playlist];
    lib.social_profiles = vec![profile];
    lib.pending_cloud_deletions = vec![deletion];
    lib.rebuild_indexes();
    lib
}

fn assert_row_matches_ddl<R: Serialize>(conn: &Connection, table: &str, row: &R) {
    let ddl_cols: Vec<String> = query_table_info(conn, table)
        .into_iter()
        .map(|c| c.name)
        .collect();
    assert!(!ddl_cols.is_empty(), "table `{table}` missing from DDL");

    let params = serde_rusqlite::to_params_named(row)
        .unwrap_or_else(|e| panic!("serde_rusqlite::to_params_named failed for `{table}`: {e}"));
    let rust_cols: Vec<String> = params
        .iter()
        .map(|(k, _)| k.strip_prefix(':').unwrap_or(k).to_owned())
        .collect();
    assert_eq!(
        ddl_cols, rust_cols,
        "column name/order mismatch between docs/sqlite-schema.sql and `{table}` row struct"
    );

    let json_val = serde_json::to_value(row)
        .unwrap_or_else(|e| panic!("serde_json::to_value failed for `{table}`: {e}"));
    let json_obj = json_val
        .as_object()
        .unwrap_or_else(|| panic!("row for `{table}` must serialize as a JSON object"));
    let json_keys: HashSet<&str> = json_obj.keys().map(String::as_str).collect();
    let ddl_set: HashSet<&str> = ddl_cols.iter().map(String::as_str).collect();
    assert_eq!(
        ddl_set, json_keys,
        "JSON key set mismatch against DDL for `{table}`"
    );
}

fn assert_structural_invariants(
    conn: &Connection,
    tables: &[MasterObject],
    views: &[MasterObject],
) {
    assert!(!views.is_empty(), "exported database must contain views");

    let actual_table_names: Vec<&str> = tables.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(actual_table_names, EXPECTED_TABLES);

    for table in tables {
        let has_strict_table_option = table.sql.rsplit_once(')').is_some_and(|(_, tail)| {
            tail.split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .any(|tok| tok.eq_ignore_ascii_case("STRICT"))
        });
        assert!(
            !has_strict_table_option,
            "table `{}` must stay portable across SQLite < 3.37.0 (no STRICT table option)",
            table.name
        );

        let cols = query_table_info(conn, &table.name);
        let pk_cols: Vec<&TableColumn> = cols.iter().filter(|c| c.pk > 0).collect();
        if let [pk] = pk_cols.as_slice()
            && pk.name == "persistent_id"
        {
            assert_eq!(
                (pk.pk, pk.not_null),
                (1, 1),
                "table `{}` single-column `persistent_id` PRIMARY KEY must also be NOT NULL",
                table.name
            );
        }
    }

    for view in views {
        let cols = query_table_info(conn, &view.name);
        assert!(
            !cols.is_empty(),
            "view `{}` must expose at least one column",
            view.name
        );
        let mut seen = HashSet::with_capacity(cols.len());
        for col in &cols {
            assert!(
                seen.insert(col.name.as_str()),
                "duplicate column `{}` in view `{}` (check SELECT * joins)",
                col.name,
                view.name
            );
        }
    }
}

#[test]
fn sqlite_schema_ddl_matches_row_structs_and_invariants() {
    let schema_sql = include_str!("../docs/sqlite-schema.sql");
    assert!(
        schema_sql.contains("\n-- Indexes"),
        "docs/sqlite-schema.sql must contain the `\\n-- Indexes` split marker"
    );
    assert_eq!(
        DistinguishedPlaylistKind::HiddenCloudPlaylistOnlyTracks.raw(),
        63,
        "v_playlist_tracks filters system_kind_raw != 63"
    );

    let dir = tempfile::tempdir().expect("create tempdir");
    let default_db = dir.path().join("default.sqlite");
    Library::default()
        .export_sqlite(&default_db)
        .expect("export default Library to SQLite");

    let rush = populated_rush_library();
    let rush_db = dir.path().join("rush.sqlite");
    rush.export_sqlite(&rush_db)
        .expect("export populated Rush Library to SQLite");

    let conn = Connection::open(&rush_db).expect("open exported SQLite database");
    let user_version: i32 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .expect("query PRAGMA user_version");
    assert_eq!(user_version, EXPORT_SCHEMA_VERSION);

    let tables = query_master_objects(
        &conn,
        "SELECT name, sql FROM sqlite_master
         WHERE type = 'table' AND name NOT LIKE 'sqlite_%'
         ORDER BY rowid",
    );
    let views = query_master_objects(
        &conn,
        "SELECT name, sql FROM sqlite_master
         WHERE type = 'view'
         ORDER BY rowid",
    );
    assert_structural_invariants(&conn, &tables, &views);

    let export = rush.to_export().expect("build LibraryExport");
    assert_row_matches_ddl(&conn, "library_metadata", &export.library_metadata);
    assert_row_matches_ddl(
        &conn,
        "songs_visible_columns",
        &export.songs_visible_columns[0],
    );
    assert_row_matches_ddl(&conn, "albums", &export.albums[0]);
    assert_row_matches_ddl(&conn, "artists", &export.artists[0]);
    assert_row_matches_ddl(&conn, "tracks", &export.tracks[0]);
    assert_row_matches_ddl(&conn, "track_extra_strings", &export.track_extra_strings[0]);
    assert_row_matches_ddl(&conn, "playlists", &export.playlists[0]);
    assert_row_matches_ddl(&conn, "playlist_items", &export.playlist_items[0]);
    assert_row_matches_ddl(
        &conn,
        "playlist_visible_columns",
        &export.playlist_visible_columns[0],
    );
    assert_row_matches_ddl(
        &conn,
        "smart_playlist_rule_groups",
        &export.smart_playlist_rule_groups[0],
    );
    assert_row_matches_ddl(
        &conn,
        "smart_playlist_rules",
        &export.smart_playlist_rules[0],
    );
    assert_row_matches_ddl(&conn, "social_profiles", &export.social_profiles[0]);
    assert_row_matches_ddl(
        &conn,
        "pending_cloud_deletions",
        &export.pending_cloud_deletions[0],
    );
}

#[test]
fn sqlite_and_json_export_value_parity() {
    let dir = tempfile::tempdir().expect("create tempdir");
    let rush = populated_rush_library();

    let db_path = dir.path().join("rush.sqlite");
    let json_path = dir.path().join("rush.json");
    rush.export_sqlite(&db_path).expect("export_sqlite");
    rush.export_json(&json_path).expect("export_json");

    let json_text = std::fs::read_to_string(&json_path).expect("read exported JSON");
    let compact_text = rush
        .to_export_json_compact()
        .expect("to_export_json_compact");
    assert!(!compact_text.contains('\n'));

    let root: Value = serde_json::from_str(&json_text).expect("parse exported JSON");
    let compact_root: Value = serde_json::from_str(&compact_text).expect("parse compact JSON");
    assert_eq!(root, compact_root);

    let obj = root.as_object().expect("JSON root must be an object");
    let mut expected_top_keys: HashSet<&str> = EXPECTED_TABLES.iter().copied().collect();
    expected_top_keys.insert("schema_version");
    let actual_top_keys: HashSet<&str> = obj.keys().map(String::as_str).collect();
    assert_eq!(actual_top_keys, expected_top_keys);
    assert_eq!(obj["schema_version"], EXPORT_SCHEMA_VERSION);
    assert!(
        obj["library_metadata"].is_object(),
        "library_metadata must serialize as a single JSON object"
    );

    let conn = Connection::open(&db_path).expect("open SQLite");
    for &table in EXPECTED_TABLES {
        let sqlite_count: i64 = conn
            .query_row(&format!("SELECT COUNT(*) FROM \"{table}\""), [], |r| {
                r.get(0)
            })
            .expect("count sqlite rows");
        let json_count = if table == "library_metadata" {
            1i64
        } else {
            i64::try_from(
                obj[table]
                    .as_array()
                    .unwrap_or_else(|| panic!("JSON key `{table}` must be an array"))
                    .len(),
            )
            .expect("row count fits in i64")
        };
        assert_eq!(
            sqlite_count, json_count,
            "row count mismatch between SQLite and JSON for `{table}`"
        );
        assert!(
            sqlite_count > 0,
            "synthetic Rush fixture must populate `{table}`"
        );
    }

    assert_eq!(obj["library_metadata"]["songs_view_as"], "songs");
    assert_eq!(obj["songs_visible_columns"][0]["column_name"], "Name");
    assert_eq!(obj["track_extra_strings"][0]["key"], "0x002B");
    assert_eq!(obj["track_extra_strings"][0]["value"], "2011 Remaster");
    assert_eq!(obj["playlist_visible_columns"][1]["column_name"], "Time");
    assert_eq!(
        obj["pending_cloud_deletions"][0]["kind"],
        "FullLibraryDeletion"
    );
    assert_eq!(obj["smart_playlist_rules"][0]["field"], "Artist");
    assert_eq!(
        obj["smart_playlist_rules"][0]["field_raw"],
        SmartField::Artist.raw()
    );
}
