//! Normalized SQLite database exporter (`Library::export_sqlite`).
//!
//! Executes the canonical hand-written DDL in `docs/sqlite-schema.sql` directly and populates
//! every table from [`crate::export::LibraryExport`] via `serde_rusqlite::to_params_named`.

use std::fs;
use std::path::Path;

use rusqlite::{Connection, Transaction};
use serde::Serialize;

use crate::error::{MusicDbError, Result};
use crate::export::temp_sibling_path;
use crate::model::Library;

const SCHEMA_SQL: &str = include_str!("../docs/sqlite-schema.sql");
const INDEXES_MARKER: &str = "\n-- Indexes";

fn split_schema_sql() -> (&'static str, &'static str) {
    SCHEMA_SQL
        .split_once(INDEXES_MARKER)
        .unwrap_or((SCHEMA_SQL, ""))
}

fn map_serde_rusqlite_err(err: serde_rusqlite::Error) -> MusicDbError {
    match err {
        serde_rusqlite::Error::Rusqlite(e) => MusicDbError::Sqlite(e),
        other => MusicDbError::Sqlite(rusqlite::Error::ToSqlConversionFailure(Box::new(other))),
    }
}

fn insert_rows<R: Serialize>(tx: &Transaction<'_>, table: &str, rows: &[R]) -> Result<()> {
    let Some((first, rest)) = rows.split_first() else {
        return Ok(());
    };
    let first_named = serde_rusqlite::to_params_named(first).map_err(map_serde_rusqlite_err)?;
    let mut sql = format!("INSERT INTO {table} (");
    for (i, (param, _)) in first_named.iter().enumerate() {
        if i > 0 {
            sql.push_str(", ");
        }
        sql.push_str(param.strip_prefix(':').unwrap_or(param));
    }
    sql.push_str(") VALUES (");
    for i in 0..first_named.len() {
        if i > 0 {
            sql.push_str(", ");
        }
        sql.push('?');
    }
    sql.push(')');

    let mut stmt = tx.prepare(&sql)?;
    stmt.execute(rusqlite::params_from_iter(
        first_named.iter().map(|(_, v)| v.as_ref()),
    ))?;
    for row in rest {
        let params = serde_rusqlite::to_params_named(row).map_err(map_serde_rusqlite_err)?;
        stmt.execute(rusqlite::params_from_iter(
            params.iter().map(|(_, v)| v.as_ref()),
        ))?;
    }
    Ok(())
}

impl Library {
    /// Exports the entire [`Library`] domain model into a normalized, indexed SQLite database file at `path`.
    ///
    /// Executes the canonical DDL in `docs/sqlite-schema.sql` (`PRAGMA user_version = 3`,
    /// [`crate::EXPORT_SCHEMA_VERSION`]) and inserts every table from [`Self::to_export`], keeping
    /// the SQLite and JSON exports 1:1.
    ///
    /// Writes to a temporary file in the destination directory first and atomically renames it to `path`
    /// on completion so an existing file is never left half-written on failure.
    ///
    /// # Errors
    /// Returns [`MusicDbError`] if creating, populating, or renaming the SQLite database fails.
    pub fn export_sqlite(&self, path: impl AsRef<Path>) -> Result<()> {
        let final_path = path.as_ref();
        let temp_path = temp_sibling_path(final_path, "library.sqlite");
        // Best-effort cleanup of any leftover temporary file from an interrupted process with the same PID.
        let _ = fs::remove_file(&temp_path);

        let write_res = self.write_sqlite_to_path(&temp_path);
        if let Err(err) = write_res {
            let _ = fs::remove_file(&temp_path);
            return Err(err);
        }

        if let Err(err) = fs::rename(&temp_path, final_path) {
            let _ = fs::remove_file(&temp_path);
            return Err(MusicDbError::Io(err));
        }

        Ok(())
    }

    fn write_sqlite_to_path(&self, path: &Path) -> Result<()> {
        let export = self.to_export()?;
        let (tables_sql, indexes_and_views_sql) = split_schema_sql();

        let mut conn = Connection::open(path)?;
        conn.execute_batch(
            "PRAGMA synchronous = OFF;
             PRAGMA journal_mode = MEMORY;
             PRAGMA foreign_keys = OFF;",
        )?;
        conn.execute_batch(tables_sql)?;

        let tx = conn.transaction()?;
        insert_rows(
            &tx,
            "library_metadata",
            std::slice::from_ref(&export.library_metadata),
        )?;
        insert_rows(&tx, "songs_visible_columns", &export.songs_visible_columns)?;
        insert_rows(&tx, "albums", &export.albums)?;
        insert_rows(&tx, "artists", &export.artists)?;
        insert_rows(&tx, "tracks", &export.tracks)?;
        insert_rows(&tx, "track_extra_strings", &export.track_extra_strings)?;
        insert_rows(&tx, "playlists", &export.playlists)?;
        insert_rows(&tx, "playlist_items", &export.playlist_items)?;
        insert_rows(
            &tx,
            "playlist_visible_columns",
            &export.playlist_visible_columns,
        )?;
        insert_rows(
            &tx,
            "smart_playlist_rule_groups",
            &export.smart_playlist_rule_groups,
        )?;
        insert_rows(&tx, "smart_playlist_rules", &export.smart_playlist_rules)?;
        insert_rows(&tx, "social_profiles", &export.social_profiles)?;
        insert_rows(
            &tx,
            "pending_cloud_deletions",
            &export.pending_cloud_deletions,
        )?;
        tx.commit()?;

        if !indexes_and_views_sql.is_empty() {
            conn.execute_batch(indexes_and_views_sql)?;
        }
        conn.close().map_err(|(_, err)| MusicDbError::Sqlite(err))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::EXPORT_SCHEMA_VERSION;
    use crate::model::{
        Album, Artist, ArtworkCacheInfo, ArtworkImageFormat, AudioTraits, CatalogAlbumType,
        CloudDeletionKind, CloudLibraryState, CloudStatus, ContentRating,
        DistinguishedPlaylistKind, DownloadedStatus, EmbeddedArtworkKind, EqualizerPreset,
        LibraryMetadata, MediaKind, PendingCloudDeletion, PersistentId, Playlist, PlaylistKind,
        PlaylistShareMode, PlaylistViewPreferences, SmartCondition, SmartConjunction, SmartField,
        SmartLimitUnit, SmartOperator, SmartPlaylistConfig, SmartPlaylistLimit, SmartRuleGroup,
        SmartRuleNode, SmartRuleValue, SmartSelectionMethod, SocialProfile, SortMode,
        SuggestionFlag, Track, TrackDrmInfo, TrackGaplessInfo, TrackSortModes, TrackVideoInfo,
    };

    fn rush_condition(field: SmartField, text: &str) -> SmartRuleNode {
        SmartRuleNode::Condition(SmartCondition {
            field,
            operator: SmartOperator::Contains,
            comparison_raw: 0x0100_0002,
            value: SmartRuleValue::Text {
                text: text.to_owned(),
            },
            description: format!("{field} contains {text}"),
        })
    }

    const ALBUM_PID: PersistentId = PersistentId(0xAA00_0000_0000_2112);
    const ARTIST_PID: PersistentId = PersistentId(0xBB00_0000_0000_2112);
    const TRACK1_PID: PersistentId = PersistentId(0xDD00_0000_0000_0001);
    const TRACK2_PID: PersistentId = PersistentId(0xDD00_0000_0000_0002);
    const SOCIAL_PID: PersistentId = PersistentId(0xEE00_0000_0000_2112);

    fn build_rush_tracks() -> Vec<Track> {
        let mut extra_strings = BTreeMap::new();
        extra_strings.insert("0x0010_narrator".to_owned(), "Neil Peart".to_owned());

        let track1 = Track {
            persistent_id: TRACK1_PID,
            title: Some("Tom Sawyer".to_owned()),
            album: Some("Moving Pictures".to_owned()),
            artist: Some("Rush".to_owned()),
            genre: Some("Progressive Rock".to_owned()),
            sort_modes: TrackSortModes {
                title: SortMode::AutoGenerated,
                artist: SortMode::CustomUserOverride,
                ..TrackSortModes::default()
            },
            track_number: 1,
            year: 1981,
            duration_ms: Some(274_000),
            sample_rate: Some(44_100.0),
            audio_channel_count: Some(6),
            video_info: Some(TrackVideoInfo {
                width: 1920,
                height: 1080,
                codec_fourcc: Some("avc1".to_owned()),
                video_bit_rate_kbps: 8000,
                avc_profile_idc: 100,
                avc_level_idc: 40,
                frame_rate_milli: 29_970,
                color_bit_depth: 24,
            }),
            gapless: Some(TrackGaplessInfo {
                encoder_delay: 2112,
                encoder_padding: 576,
                flags: 1,
                total_samples: 10_804_500,
                last_eight_frames_offset: 4096,
            }),
            equalizer_preset: Some(EqualizerPreset::from("#!#116#!#")),
            star_rating: 100,
            suggestion_flag: SuggestionFlag::Favorite,
            suggestion_locally_modified: true,
            audio_traits: AudioTraits::LOSSLESS | AudioTraits::SPATIAL_AUDIO,
            downloaded_audio_traits: AudioTraits::LOSSLESS,
            drm: Some(TrackDrmInfo {
                account_id: Some(2112_1981),
                platform: 1,
                version_restrictions: 0x0701_0100,
            }),
            cloud_saga_id: Some(0xFFFF_FFFF_FFFF_FFFD),
            downloaded_state: DownloadedStatus::DownloadedLocal,
            cloud_status: CloudStatus::Matched,
            content_advisory: ContentRating::Clean,
            media_type: MediaKind::Music,
            album_persistent_id: Some(ALBUM_PID),
            artist_persistent_id: Some(ARTIST_PID),
            artwork_cache: Some(ArtworkCacheInfo {
                source_kind: 12,
                cache_state: 8,
                size_kind: 1,
                image_format: ArtworkImageFormat::Jpeg,
            }),
            embedded_artwork: Some(EmbeddedArtworkKind::Embedded),
            extra_strings,
            ..Track::default()
        };

        let track2 = Track {
            persistent_id: TRACK2_PID,
            title: Some("Limelight".to_owned()),
            album: Some("Moving Pictures".to_owned()),
            artist: Some("Rush".to_owned()),
            album_persistent_id: Some(ALBUM_PID),
            artist_persistent_id: Some(ARTIST_PID),
            ..Track::default()
        };

        vec![track1, track2]
    }

    fn build_rush_smart_tree() -> SmartRuleGroup {
        SmartRuleGroup {
            conjunction: SmartConjunction::All,
            negated: false,
            rules: vec![
                rush_condition(SmartField::Artist, "Rush"),
                SmartRuleNode::Group(SmartRuleGroup {
                    conjunction: SmartConjunction::Any,
                    negated: false,
                    rules: vec![
                        rush_condition(SmartField::Album, "Moving Pictures"),
                        SmartRuleNode::Group(SmartRuleGroup {
                            conjunction: SmartConjunction::All,
                            negated: true,
                            rules: vec![rush_condition(SmartField::Title, "Live")],
                        }),
                    ],
                }),
                SmartRuleNode::Group(SmartRuleGroup {
                    conjunction: SmartConjunction::Any,
                    negated: false,
                    rules: vec![rush_condition(SmartField::Genre, "Rock")],
                }),
            ],
        }
    }

    fn build_rush_playlists() -> Vec<Playlist> {
        vec![
            Playlist {
                persistent_id: PersistentId(0xCC00_0000_0000_0001),
                name: Some("Library".to_owned()),
                kind: PlaylistKind::Master,
                is_master: true,
                track_persistent_ids: vec![TRACK1_PID, TRACK2_PID],
                ..Playlist::default()
            },
            Playlist {
                persistent_id: PersistentId(0xCC00_0000_0000_0002),
                name: Some("Hidden Cloud Container".to_owned()),
                kind: PlaylistKind::Distinguished,
                system_kind: DistinguishedPlaylistKind::from(63),
                track_persistent_ids: vec![TRACK1_PID],
                ..Playlist::default()
            },
            Playlist {
                persistent_id: PersistentId(0xCC00_0000_0000_0003),
                name: Some("Rush: Smart".to_owned()),
                kind: PlaylistKind::Smart,
                is_smart: true,
                system_kind: DistinguishedPlaylistKind::None,
                suggestion_flag: SuggestionFlag::Favorite,
                suggestion_locally_modified: true,
                share_mode: PlaylistShareMode::PublicShared,
                author_social_profile_persistent_id: Some(SOCIAL_PID),
                artwork_cache: Some(ArtworkCacheInfo {
                    source_kind: 60,
                    cache_state: 8,
                    size_kind: 1,
                    image_format: ArtworkImageFormat::Png,
                }),
                track_persistent_ids: vec![TRACK1_PID, TRACK2_PID],
                smart_playlist: Some(SmartPlaylistConfig {
                    live_updating: true,
                    match_rules: true,
                    match_only_checked_items: false,
                    is_genius: true,
                    limit: Some(SmartPlaylistLimit {
                        count: 25,
                        unit: SmartLimitUnit::Items,
                        selection: SmartSelectionMethod::MostOftenPlayed,
                    }),
                    rule_group: Some(build_rush_smart_tree()),
                }),
                view_preferences: Some(PlaylistViewPreferences {
                    view_as: Some("Playlist".to_owned()),
                    sort_field: Some("Title".to_owned()),
                    sort_ascending: Some(true),
                    visible_columns: vec!["Title".to_owned(), "Artist".to_owned()],
                }),
                ..Playlist::default()
            },
            Playlist {
                persistent_id: PersistentId(0xCC00_0000_0000_0004),
                name: Some("Rush: Standard".to_owned()),
                kind: PlaylistKind::Standard,
                track_persistent_ids: vec![TRACK2_PID],
                ..Playlist::default()
            },
        ]
    }

    fn build_rush_fixture() -> Library {
        let mut lib = Library::default();
        lib.metadata = LibraryMetadata {
            persistent_id: PersistentId(0x1111_2222_3333_4444),
            file_size: 211_200,
            app_version: "1.6.0.151".to_owned(),
            active_account_id: Some(1_000_001),
            cloud_library_account_id: Some(1_000_002),
            store_account_id: Some(1_000_003),
            cloud_library_state: Some(CloudLibraryState::Enabled),
            songs_view_preferences: Some(PlaylistViewPreferences {
                view_as: Some("Songs".to_owned()),
                sort_field: Some("Artist".to_owned()),
                sort_ascending: Some(true),
                visible_columns: vec!["Title".to_owned(), "Artist".to_owned()],
            }),
            ..LibraryMetadata::default()
        };
        lib.albums = vec![Album {
            persistent_id: ALBUM_PID,
            title: Some("Moving Pictures".to_owned()),
            artist: Some("Rush".to_owned()),
            catalog_genre: Some("Hard Rock".to_owned()),
            catalog_album_type: CatalogAlbumType::Single,
            star_rating: 100,
            suggestion_flag: SuggestionFlag::Favorite,
            suggestion_locally_modified: true,
            ..Album::default()
        }];
        lib.artists = vec![Artist {
            persistent_id: ARTIST_PID,
            name: Some("Rush".to_owned()),
            suggestion_flag: SuggestionFlag::SuggestLess,
            artwork_cache: Some(ArtworkCacheInfo {
                source_kind: 45,
                cache_state: 5,
                size_kind: 1,
                image_format: ArtworkImageFormat::Jpeg,
            }),
            ..Artist::default()
        }];
        lib.tracks = build_rush_tracks();
        lib.playlists = build_rush_playlists();
        lib.social_profiles = vec![SocialProfile {
            persistent_id: SOCIAL_PID,
            name: Some("Geddy Lee".to_owned()),
            artwork_cache: Some(ArtworkCacheInfo {
                source_kind: 70,
                cache_state: 5,
                size_kind: 1,
                image_format: ArtworkImageFormat::Jpeg,
            }),
            ..SocialProfile::default()
        }];
        lib.pending_cloud_deletions = vec![PendingCloudDeletion {
            cloud_saga_id: 2112,
            kind: CloudDeletionKind::FullLibraryDeletion,
        }];
        lib.rebuild_indexes();
        lib
    }

    #[derive(Debug, PartialEq)]
    struct TrackCheckRow {
        downloaded_raw: i64,
        downloaded_text: String,
        cloud_raw: i64,
        cloud_text: String,
        advisory_raw: i64,
        advisory_text: String,
        media_raw: i64,
        media_text: String,
        suggestion_raw: i64,
        suggestion_text: String,
        suggestion_local: i64,
        sample_rate: f64,
        audio_channel_count: Option<i64>,
        saga_id: i64,
        video_width: Option<i64>,
        equalizer_preset_id: Option<i64>,
    }

    #[derive(Debug, PartialEq, Eq)]
    struct SmartRuleGroupCheckRow {
        group_id: i64,
        parent_group_id: Option<i64>,
        position: i64,
        depth: i64,
        conjunction: String,
        negated: i64,
    }

    #[derive(Debug, PartialEq, Eq)]
    struct SmartRuleCheckRow {
        rule_index: i64,
        group_id: i64,
        position: i64,
        field_raw: i64,
        field: String,
        operator_raw: i64,
        operator: String,
    }

    fn assert_track_columns(conn: &Connection) {
        let row = conn
            .query_row(
                "SELECT downloaded_state_raw, downloaded_state,
                        cloud_status_raw, cloud_status,
                        content_advisory_raw, content_advisory,
                        media_type_raw, media_type,
                        suggestion_flag_raw, suggestion_flag, suggestion_locally_modified,
                        sample_rate, audio_channel_count, cloud_saga_id, video_width,
                        equalizer_preset_id
                 FROM tracks WHERE persistent_id = 'DD00000000000001'",
                [],
                |r| {
                    Ok(TrackCheckRow {
                        downloaded_raw: r.get(0)?,
                        downloaded_text: r.get(1)?,
                        cloud_raw: r.get(2)?,
                        cloud_text: r.get(3)?,
                        advisory_raw: r.get(4)?,
                        advisory_text: r.get(5)?,
                        media_raw: r.get(6)?,
                        media_text: r.get(7)?,
                        suggestion_raw: r.get(8)?,
                        suggestion_text: r.get(9)?,
                        suggestion_local: r.get(10)?,
                        sample_rate: r.get(11)?,
                        audio_channel_count: r.get(12)?,
                        saga_id: r.get(13)?,
                        video_width: r.get(14)?,
                        equalizer_preset_id: r.get(15)?,
                    })
                },
            )
            .expect("query standardized track columns");

        assert_eq!(
            row.downloaded_raw,
            i64::from(DownloadedStatus::DownloadedLocal.raw())
        );
        assert_eq!(row.downloaded_text, "DownloadedLocal");
        assert_eq!(row.cloud_raw, i64::from(CloudStatus::Matched.raw()));
        assert_eq!(row.cloud_text, "Matched");
        assert_eq!(row.advisory_raw, i64::from(ContentRating::Clean.raw()));
        assert_eq!(row.advisory_text, "Clean");
        assert_eq!(row.media_raw, i64::from(MediaKind::Music.raw()));
        assert_eq!(row.media_text, "Music");
        assert_eq!(
            row.suggestion_raw,
            i64::from(SuggestionFlag::Favorite.raw())
        );
        assert_eq!(row.suggestion_text, "Favorite");
        assert_eq!(row.suggestion_local, 1);
        assert!((row.sample_rate - 44_100.0).abs() < f64::EPSILON);
        assert_eq!(row.audio_channel_count, Some(6));
        assert_eq!(row.saga_id, -3);
        assert_eq!(row.video_width, Some(1920));
        assert_eq!(row.equalizer_preset_id, Some(116));

        let (vid_w, eq_raw): (Option<i64>, Option<String>) = conn
            .query_row(
                "SELECT video_width, equalizer_raw
                 FROM tracks WHERE persistent_id = 'DD00000000000002'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .expect("query nullable track sub-structs");
        assert_eq!((vid_w, eq_raw), (None, None));

        let extra: (String, String, String) = conn
            .query_row(
                "SELECT track_persistent_id, key, value FROM track_extra_strings",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .expect("query track_extra_strings");
        assert_eq!(
            extra,
            (
                "DD00000000000001".to_owned(),
                "0x0010_narrator".to_owned(),
                "Neil Peart".to_owned()
            )
        );

        assert_track_gapless_and_drm_columns(conn);
    }

    #[derive(Debug, PartialEq, Eq)]
    struct TrackGaplessDrmRow {
        encoder_delay: Option<i64>,
        encoder_padding: Option<i64>,
        playback_flags: Option<i64>,
        total_samples: Option<i64>,
        last_eight_frames_offset: Option<i64>,
        drm_account_id: Option<i64>,
        drm_platform: Option<i64>,
        drm_version_restrictions: Option<i64>,
    }

    fn assert_track_gapless_and_drm_columns(conn: &Connection) {
        let query = "SELECT gapless_encoder_delay, gapless_encoder_padding, gapless_playback_flags,
                            gapless_total_samples, gapless_last_eight_frames_offset,
                            drm_account_id, drm_platform, drm_version_restrictions
                     FROM tracks WHERE persistent_id = ?1";
        let read_row = |pid: &str| {
            conn.query_row(query, [pid], |r| {
                Ok(TrackGaplessDrmRow {
                    encoder_delay: r.get(0)?,
                    encoder_padding: r.get(1)?,
                    playback_flags: r.get(2)?,
                    total_samples: r.get(3)?,
                    last_eight_frames_offset: r.get(4)?,
                    drm_account_id: r.get(5)?,
                    drm_platform: r.get(6)?,
                    drm_version_restrictions: r.get(7)?,
                })
            })
            .expect("query gapless and drm columns")
        };

        assert_eq!(
            read_row("DD00000000000001"),
            TrackGaplessDrmRow {
                encoder_delay: Some(2112),
                encoder_padding: Some(576),
                playback_flags: Some(1),
                total_samples: Some(10_804_500),
                last_eight_frames_offset: Some(4096),
                drm_account_id: Some(2112_1981),
                drm_platform: Some(1),
                drm_version_restrictions: Some(0x0701_0100),
            }
        );
        assert_eq!(
            read_row("DD00000000000002"),
            TrackGaplessDrmRow {
                encoder_delay: None,
                encoder_padding: None,
                playback_flags: None,
                total_samples: None,
                last_eight_frames_offset: None,
                drm_account_id: None,
                drm_platform: None,
                drm_version_restrictions: None,
            }
        );
    }

    #[derive(Debug, PartialEq, Eq)]
    struct ArtworkCacheCheckRow {
        source_kind: Option<i64>,
        cache_state: Option<i64>,
        size_kind: Option<i64>,
        image_format_raw: Option<i64>,
        image_format: Option<String>,
    }

    fn assert_artwork_cache_columns(conn: &Connection) {
        let query_cache = |table: &str, pid: &str| {
            let sql = format!(
                "SELECT artwork_source_kind, artwork_cache_state, artwork_size_kind,
                        artwork_image_format_raw, artwork_image_format
                 FROM {table} WHERE persistent_id = ?1"
            );
            conn.query_row(&sql, [pid], |r| {
                Ok(ArtworkCacheCheckRow {
                    source_kind: r.get(0)?,
                    cache_state: r.get(1)?,
                    size_kind: r.get(2)?,
                    image_format_raw: r.get(3)?,
                    image_format: r.get(4)?,
                })
            })
            .expect("query artwork_cache columns")
        };

        assert_eq!(
            query_cache("tracks", "DD00000000000001"),
            ArtworkCacheCheckRow {
                source_kind: Some(12),
                cache_state: Some(8),
                size_kind: Some(1),
                image_format_raw: Some(1),
                image_format: Some("Jpeg".to_owned()),
            }
        );
        assert_eq!(
            query_cache("tracks", "DD00000000000002"),
            ArtworkCacheCheckRow {
                source_kind: None,
                cache_state: None,
                size_kind: None,
                image_format_raw: None,
                image_format: None,
            }
        );
        assert_eq!(
            query_cache("artists", "BB00000000002112"),
            ArtworkCacheCheckRow {
                source_kind: Some(45),
                cache_state: Some(5),
                size_kind: Some(1),
                image_format_raw: Some(1),
                image_format: Some("Jpeg".to_owned()),
            }
        );
        assert_eq!(
            query_cache("playlists", "CC00000000000003"),
            ArtworkCacheCheckRow {
                source_kind: Some(60),
                cache_state: Some(8),
                size_kind: Some(1),
                image_format_raw: Some(2),
                image_format: Some("Png".to_owned()),
            }
        );
        assert_eq!(
            query_cache("playlists", "CC00000000000004"),
            ArtworkCacheCheckRow {
                source_kind: None,
                cache_state: None,
                size_kind: None,
                image_format_raw: None,
                image_format: None,
            }
        );
        assert_eq!(
            query_cache("social_profiles", "EE00000000002112"),
            ArtworkCacheCheckRow {
                source_kind: Some(70),
                cache_state: Some(5),
                size_kind: Some(1),
                image_format_raw: Some(1),
                image_format: Some("Jpeg".to_owned()),
            }
        );
    }

    #[derive(Debug, PartialEq, Eq)]
    struct SmartPlaylistCheckRow {
        system_kind_raw: i64,
        system_kind: String,
        share_mode_raw: i64,
        share_mode: String,
        suggestion_flag_raw: i64,
        smart_is_genius: Option<i64>,
        smart_limit_count: Option<i64>,
        smart_limit_unit_raw: Option<i64>,
        smart_limit_unit: Option<String>,
        view_as: Option<String>,
    }

    #[derive(Debug, PartialEq, Eq)]
    struct StandardPlaylistOptsRow {
        smart_live_updating: Option<i64>,
        smart_is_genius: Option<i64>,
        smart_limit_unit_raw: Option<i64>,
        smart_limit_unit: Option<String>,
        view_as: Option<String>,
        sort_field: Option<String>,
        sort_ascending: Option<i64>,
    }

    #[derive(Debug, PartialEq, Eq)]
    struct LibraryMetaCheckRow {
        file_size: i64,
        active_account_id: Option<i64>,
        cloud_library_account_id: Option<i64>,
        store_account_id: Option<i64>,
        songs_view_as: Option<String>,
        songs_sort_field: Option<String>,
        songs_sort_ascending: Option<i64>,
    }

    fn assert_library_metadata_columns(conn: &Connection) {
        let meta_row = conn
            .query_row(
                "SELECT file_size, active_account_id, cloud_library_account_id, store_account_id,
                        songs_view_as, songs_sort_field, songs_sort_ascending
                 FROM library_metadata",
                [],
                |r| {
                    Ok(LibraryMetaCheckRow {
                        file_size: r.get(0)?,
                        active_account_id: r.get(1)?,
                        cloud_library_account_id: r.get(2)?,
                        store_account_id: r.get(3)?,
                        songs_view_as: r.get(4)?,
                        songs_sort_field: r.get(5)?,
                        songs_sort_ascending: r.get(6)?,
                    })
                },
            )
            .expect("query library_metadata columns");
        assert_eq!(
            meta_row,
            LibraryMetaCheckRow {
                file_size: 211_200,
                active_account_id: Some(1_000_001),
                cloud_library_account_id: Some(1_000_002),
                store_account_id: Some(1_000_003),
                songs_view_as: Some("Songs".to_owned()),
                songs_sort_field: Some("Artist".to_owned()),
                songs_sort_ascending: Some(1),
            }
        );

        let mut col_stmt = conn
            .prepare("SELECT position, column_name FROM songs_visible_columns ORDER BY position")
            .expect("prepare songs_visible_columns");
        let songs_cols: Vec<(i64, String)> = col_stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .expect("query songs_visible_columns")
            .collect::<std::result::Result<Vec<_>, _>>()
            .expect("collect songs_visible_columns");
        assert_eq!(
            songs_cols,
            vec![(0, "Title".to_owned()), (1, "Artist".to_owned())]
        );
    }

    fn assert_album_and_artist_columns(conn: &Connection) {
        let album_sf: (i64, String) = conn
            .query_row(
                "SELECT suggestion_flag_raw, suggestion_flag FROM albums",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .expect("query album suggestion_flag");
        assert_eq!(album_sf, (2, "Favorite".to_owned()));

        let artist_sf: (i64, String) = conn
            .query_row(
                "SELECT suggestion_flag_raw, suggestion_flag FROM artists",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .expect("query artist suggestion_flag");
        assert_eq!(artist_sf, (3, "SuggestLess".to_owned()));

        let deletion: (i64, i64, String) = conn
            .query_row(
                "SELECT cloud_saga_id, kind_raw, kind FROM pending_cloud_deletions",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .expect("query pending_cloud_deletions");
        assert_eq!(deletion, (2112, 0, "FullLibraryDeletion".to_owned()));
    }

    fn assert_playlist_columns(conn: &Connection) {
        let smart_row = conn
            .query_row(
                "SELECT system_kind_raw, system_kind, share_mode_raw, share_mode,
                        suggestion_flag_raw, smart_is_genius, smart_limit_count,
                        smart_limit_unit_raw, smart_limit_unit, view_as
                 FROM playlists WHERE persistent_id = 'CC00000000000003'",
                [],
                |r| {
                    Ok(SmartPlaylistCheckRow {
                        system_kind_raw: r.get(0)?,
                        system_kind: r.get(1)?,
                        share_mode_raw: r.get(2)?,
                        share_mode: r.get(3)?,
                        suggestion_flag_raw: r.get(4)?,
                        smart_is_genius: r.get(5)?,
                        smart_limit_count: r.get(6)?,
                        smart_limit_unit_raw: r.get(7)?,
                        smart_limit_unit: r.get(8)?,
                        view_as: r.get(9)?,
                    })
                },
            )
            .expect("query smart playlist");
        assert_eq!(
            smart_row,
            SmartPlaylistCheckRow {
                system_kind_raw: 0,
                system_kind: "None".to_owned(),
                share_mode_raw: i64::from(PlaylistShareMode::PublicShared.raw()),
                share_mode: "PublicShared".to_owned(),
                suggestion_flag_raw: 2,
                smart_is_genius: Some(1),
                smart_limit_count: Some(25),
                smart_limit_unit_raw: Some(i64::from(SmartLimitUnit::Items.raw())),
                smart_limit_unit: Some("Items".to_owned()),
                view_as: Some("Playlist".to_owned()),
            }
        );

        assert_playlist_visible_columns(conn);

        let std_opts = conn
            .query_row(
                "SELECT smart_live_updating, smart_is_genius, smart_limit_unit_raw,
                        smart_limit_unit, view_as, sort_field, sort_ascending
                 FROM playlists WHERE persistent_id = 'CC00000000000004'",
                [],
                |r| {
                    Ok(StandardPlaylistOptsRow {
                        smart_live_updating: r.get(0)?,
                        smart_is_genius: r.get(1)?,
                        smart_limit_unit_raw: r.get(2)?,
                        smart_limit_unit: r.get(3)?,
                        view_as: r.get(4)?,
                        sort_field: r.get(5)?,
                        sort_ascending: r.get(6)?,
                    })
                },
            )
            .expect("query standard playlist optional cols");
        assert_eq!(
            std_opts,
            StandardPlaylistOptsRow {
                smart_live_updating: None,
                smart_is_genius: None,
                smart_limit_unit_raw: None,
                smart_limit_unit: None,
                view_as: None,
                sort_field: None,
                sort_ascending: None,
            }
        );
    }

    fn assert_playlist_visible_columns(conn: &Connection) {
        let mut pcol_stmt = conn
            .prepare(
                "SELECT playlist_persistent_id, position, column_name
                 FROM playlist_visible_columns ORDER BY position",
            )
            .expect("prepare playlist_visible_columns");
        let pcols: Vec<(String, i64, String)> = pcol_stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .expect("query playlist_visible_columns")
            .collect::<std::result::Result<Vec<_>, _>>()
            .expect("collect playlist_visible_columns");
        assert_eq!(
            pcols,
            vec![
                ("CC00000000000003".to_owned(), 0, "Title".to_owned()),
                ("CC00000000000003".to_owned(), 1, "Artist".to_owned()),
            ]
        );
    }

    fn assert_views(conn: &Connection) {
        let mut pt_stmt = conn
            .prepare("SELECT * FROM v_playlist_tracks")
            .expect("prepare v_playlist_tracks");
        let pt_rows: Vec<(String, String)> = pt_stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>("playlist_persistent_id")?,
                    r.get::<_, String>("track_persistent_id")?,
                ))
            })
            .expect("query v_playlist_tracks")
            .collect::<std::result::Result<Vec<_>, _>>()
            .expect("collect v_playlist_tracks");
        assert_eq!(
            pt_rows,
            vec![
                ("CC00000000000003".to_owned(), "DD00000000000001".to_owned()),
                ("CC00000000000003".to_owned(), "DD00000000000002".to_owned()),
                ("CC00000000000004".to_owned(), "DD00000000000002".to_owned()),
            ]
        );

        let mut te_stmt = conn
            .prepare("SELECT * FROM v_tracks_enriched")
            .expect("prepare v_tracks_enriched");
        let te_count = te_stmt
            .query_map([], |r| r.get::<_, String>("persistent_id"))
            .expect("query v_tracks_enriched")
            .count();
        assert_eq!(te_count, 2);
    }

    fn assert_smart_rule_groups(conn: &Connection) {
        let mut group_stmt = conn
            .prepare(
                "SELECT group_id, parent_group_id, position, depth, conjunction, negated
                 FROM smart_playlist_rule_groups
                 WHERE playlist_persistent_id = 'CC00000000000003'
                 ORDER BY group_id",
            )
            .expect("prepare smart_playlist_rule_groups");
        let groups: Vec<SmartRuleGroupCheckRow> = group_stmt
            .query_map([], |r| {
                Ok(SmartRuleGroupCheckRow {
                    group_id: r.get(0)?,
                    parent_group_id: r.get(1)?,
                    position: r.get(2)?,
                    depth: r.get(3)?,
                    conjunction: r.get(4)?,
                    negated: r.get(5)?,
                })
            })
            .expect("query smart_playlist_rule_groups")
            .collect::<std::result::Result<Vec<_>, _>>()
            .expect("collect smart_playlist_rule_groups");
        assert_eq!(
            groups,
            vec![
                SmartRuleGroupCheckRow {
                    group_id: 0,
                    parent_group_id: None,
                    position: 0,
                    depth: 0,
                    conjunction: "All".to_owned(),
                    negated: 0,
                },
                SmartRuleGroupCheckRow {
                    group_id: 1,
                    parent_group_id: Some(0),
                    position: 1,
                    depth: 1,
                    conjunction: "Any".to_owned(),
                    negated: 0,
                },
                SmartRuleGroupCheckRow {
                    group_id: 2,
                    parent_group_id: Some(1),
                    position: 1,
                    depth: 2,
                    conjunction: "All".to_owned(),
                    negated: 1,
                },
                SmartRuleGroupCheckRow {
                    group_id: 3,
                    parent_group_id: Some(0),
                    position: 2,
                    depth: 1,
                    conjunction: "Any".to_owned(),
                    negated: 0,
                },
            ]
        );
    }

    fn assert_smart_rules(conn: &Connection) {
        assert_smart_rule_groups(conn);

        let mut rule_stmt = conn
            .prepare(
                "SELECT rule_index, group_id, position, field_raw, field, operator_raw, operator
                 FROM smart_playlist_rules
                 WHERE playlist_persistent_id = 'CC00000000000003'
                 ORDER BY rule_index",
            )
            .expect("prepare smart_playlist_rules");
        let rules: Vec<SmartRuleCheckRow> = rule_stmt
            .query_map([], |r| {
                Ok(SmartRuleCheckRow {
                    rule_index: r.get(0)?,
                    group_id: r.get(1)?,
                    position: r.get(2)?,
                    field_raw: r.get(3)?,
                    field: r.get(4)?,
                    operator_raw: r.get(5)?,
                    operator: r.get(6)?,
                })
            })
            .expect("query smart_playlist_rules")
            .collect::<std::result::Result<Vec<_>, _>>()
            .expect("collect smart_playlist_rules");
        assert_eq!(
            rules,
            vec![
                SmartRuleCheckRow {
                    rule_index: 0,
                    group_id: 0,
                    position: 0,
                    field_raw: 0x04,
                    field: "Artist".to_owned(),
                    operator_raw: 0x0100_0002,
                    operator: "Contains".to_owned(),
                },
                SmartRuleCheckRow {
                    rule_index: 1,
                    group_id: 1,
                    position: 0,
                    field_raw: 0x03,
                    field: "Album".to_owned(),
                    operator_raw: 0x0100_0002,
                    operator: "Contains".to_owned(),
                },
                SmartRuleCheckRow {
                    rule_index: 2,
                    group_id: 2,
                    position: 0,
                    field_raw: 0x02,
                    field: "Title".to_owned(),
                    operator_raw: 0x0100_0002,
                    operator: "Contains".to_owned(),
                },
                SmartRuleCheckRow {
                    rule_index: 3,
                    group_id: 3,
                    position: 0,
                    field_raw: 0x08,
                    field: "Genre".to_owned(),
                    operator_raw: 0x0100_0002,
                    operator: "Contains".to_owned(),
                },
            ]
        );
    }

    #[test]
    fn export_sqlite_enums_views_normalized_tables_and_rule_groups() {
        let lib = build_rush_fixture();

        let dir = tempfile::tempdir().expect("create tempdir");
        let db_path = dir.path().join("rush_schema_test.sqlite");
        lib.export_sqlite(&db_path).expect("export_sqlite");

        let conn = Connection::open(&db_path).expect("open sqlite");

        let user_version: i32 = conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .expect("query user_version");
        assert_eq!(user_version, EXPORT_SCHEMA_VERSION);

        // `PRIMARY KEY NOT NULL` must be explicit on TEXT primary keys so SQLite rejects NULL inserts.
        let (pk_notnull, pk_flag): (i64, i64) = conn
            .query_row(
                "SELECT \"notnull\", pk FROM pragma_table_info('tracks') WHERE name = 'persistent_id'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("query tracks.persistent_id table_info");
        assert_eq!((pk_notnull, pk_flag), (1, 1));
        assert!(
            conn.execute("INSERT INTO tracks (persistent_id) VALUES (NULL)", [])
                .is_err(),
            "TEXT PRIMARY KEY NOT NULL must reject NULL persistent_id"
        );

        assert_library_metadata_columns(&conn);
        assert_track_columns(&conn);
        assert_artwork_cache_columns(&conn);
        assert_album_and_artist_columns(&conn);
        assert_playlist_columns(&conn);
        assert_views(&conn);
        assert_smart_rules(&conn);
    }

    struct ReconstructedConditionRow {
        group_id: i64,
        position: i64,
        condition: SmartCondition,
    }

    fn reconstruct_smart_rule_group(
        groups: &[SmartRuleGroupCheckRow],
        rules: &[ReconstructedConditionRow],
        group_id: i64,
        expected_depth: i64,
    ) -> SmartRuleGroup {
        let g = groups
            .iter()
            .find(|row| row.group_id == group_id)
            .expect("group row must exist");
        assert_eq!(g.depth, expected_depth);
        let conjunction = match g.conjunction.as_str() {
            "All" => SmartConjunction::All,
            "Any" => SmartConjunction::Any,
            other => panic!("unexpected conjunction {other}"),
        };

        let mut children: Vec<(i64, SmartRuleNode)> = Vec::new();
        for child_g in groups
            .iter()
            .filter(|row| row.parent_group_id == Some(group_id))
        {
            let sub =
                reconstruct_smart_rule_group(groups, rules, child_g.group_id, expected_depth + 1);
            children.push((child_g.position, SmartRuleNode::Group(sub)));
        }
        for cond_row in rules.iter().filter(|row| row.group_id == group_id) {
            children.push((
                cond_row.position,
                SmartRuleNode::Condition(cond_row.condition.clone()),
            ));
        }
        children.sort_by_key(|(pos, _)| *pos);
        for (expected_pos, (actual_pos, _)) in children.iter().enumerate() {
            assert_eq!(*actual_pos, i64::try_from(expected_pos).unwrap());
        }

        SmartRuleGroup {
            conjunction,
            negated: g.negated != 0,
            rules: children.into_iter().map(|(_, node)| node).collect(),
        }
    }

    fn load_smart_rule_tree(conn: &Connection, pid: &str) -> SmartRuleGroup {
        let mut g_stmt = conn
            .prepare(
                "SELECT group_id, parent_group_id, position, depth, conjunction, negated
                 FROM smart_playlist_rule_groups
                 WHERE playlist_persistent_id = ?1
                 ORDER BY group_id",
            )
            .expect("prepare groups");
        let groups: Vec<SmartRuleGroupCheckRow> = g_stmt
            .query_map([pid], |r| {
                Ok(SmartRuleGroupCheckRow {
                    group_id: r.get(0)?,
                    parent_group_id: r.get(1)?,
                    position: r.get(2)?,
                    depth: r.get(3)?,
                    conjunction: r.get(4)?,
                    negated: r.get(5)?,
                })
            })
            .expect("query groups")
            .collect::<std::result::Result<Vec<_>, _>>()
            .expect("collect groups");

        let mut r_stmt = conn
            .prepare(
                "SELECT group_id, position, field_raw, field, operator_raw, operator,
                        description, value_json
                 FROM smart_playlist_rules
                 WHERE playlist_persistent_id = ?1
                 ORDER BY rule_index",
            )
            .expect("prepare rules");
        let rules: Vec<ReconstructedConditionRow> = r_stmt
            .query_map([pid], |r| {
                let group_id: i64 = r.get(0)?;
                let position: i64 = r.get(1)?;
                let field_raw: u32 = r.get(2)?;
                let field_text: String = r.get(3)?;
                let operator_raw: u32 = r.get(4)?;
                let operator_text: String = r.get(5)?;
                let description: String = r.get(6)?;
                let value_json: String = r.get(7)?;
                let field = SmartField::from(field_raw);
                let operator = SmartOperator::from(operator_raw);
                assert_eq!(field.to_string(), field_text);
                assert_eq!(operator.to_string(), operator_text);
                let value: SmartRuleValue =
                    serde_json::from_str(&value_json).expect("deserialize value_json");
                Ok(ReconstructedConditionRow {
                    group_id,
                    position,
                    condition: SmartCondition {
                        field,
                        operator,
                        comparison_raw: operator_raw,
                        value,
                        description,
                    },
                })
            })
            .expect("query rules")
            .collect::<std::result::Result<Vec<_>, _>>()
            .expect("collect rules");

        let root = groups
            .iter()
            .find(|g| g.parent_group_id.is_none())
            .expect("root group must exist");
        assert_eq!((root.group_id, root.position, root.depth), (0, 0, 0));
        reconstruct_smart_rule_group(&groups, &rules, root.group_id, 0)
    }

    fn smart_group(
        conjunction: SmartConjunction,
        negated: bool,
        rules: Vec<SmartRuleNode>,
    ) -> SmartRuleGroup {
        SmartRuleGroup {
            conjunction,
            negated,
            rules,
        }
    }

    fn build_smart_rule_tree_cases() -> Vec<(PersistentId, &'static str, SmartRuleGroup)> {
        vec![
            (
                PersistentId(0xCC00_0000_0000_1001),
                "Rush: Negated Group-Only Root",
                smart_group(
                    SmartConjunction::Any,
                    true,
                    vec![
                        SmartRuleNode::Group(smart_group(
                            SmartConjunction::All,
                            false,
                            vec![rush_condition(SmartField::Artist, "Rush")],
                        )),
                        SmartRuleNode::Group(smart_group(
                            SmartConjunction::Any,
                            true,
                            vec![rush_condition(SmartField::Album, "Signals")],
                        )),
                    ],
                ),
            ),
            (
                PersistentId(0xCC00_0000_0000_1002),
                "Rush: Negated Group-Only Intermediate",
                smart_group(
                    SmartConjunction::All,
                    false,
                    vec![SmartRuleNode::Group(smart_group(
                        SmartConjunction::All,
                        true,
                        vec![SmartRuleNode::Group(smart_group(
                            SmartConjunction::Any,
                            false,
                            vec![
                                rush_condition(SmartField::Title, "Subdivisions"),
                                rush_condition(SmartField::Title, "Analog Kid"),
                            ],
                        ))],
                    ))],
                ),
            ),
            (
                PersistentId(0xCC00_0000_0000_1003),
                "Rush: Interleaved Siblings",
                smart_group(
                    SmartConjunction::All,
                    false,
                    vec![
                        rush_condition(SmartField::Artist, "Rush"),
                        SmartRuleNode::Group(smart_group(
                            SmartConjunction::Any,
                            false,
                            vec![
                                rush_condition(SmartField::Album, "2112"),
                                rush_condition(SmartField::Album, "Hemispheres"),
                            ],
                        )),
                        rush_condition(SmartField::Genre, "Progressive Rock"),
                    ],
                ),
            ),
            (
                PersistentId(0xCC00_0000_0000_1004),
                "Rush: Standalone Empty Group",
                smart_group(SmartConjunction::Any, false, Vec::new()),
            ),
            (
                PersistentId(0xCC00_0000_0000_1005),
                "Rush: Nested Empty Group",
                smart_group(
                    SmartConjunction::All,
                    false,
                    vec![
                        SmartRuleNode::Group(smart_group(SmartConjunction::Any, true, Vec::new())),
                        rush_condition(SmartField::Title, "La Villa Strangiato"),
                    ],
                ),
            ),
        ]
    }

    #[test]
    fn export_sqlite_smart_rule_trees_roundtrip_without_json() {
        let cases = build_smart_rule_tree_cases();
        let mut lib = Library::default();
        lib.playlists = cases
            .iter()
            .map(|(pid, name, tree)| Playlist {
                persistent_id: *pid,
                name: Some((*name).to_owned()),
                kind: PlaylistKind::Smart,
                is_smart: true,
                smart_playlist: Some(SmartPlaylistConfig {
                    live_updating: true,
                    match_rules: true,
                    rule_group: Some(tree.clone()),
                    ..SmartPlaylistConfig::default()
                }),
                ..Playlist::default()
            })
            .collect();
        lib.rebuild_indexes();

        let dir = tempfile::tempdir().expect("create tempdir");
        let db_path = dir.path().join("rush_smart_trees.sqlite");
        lib.export_sqlite(&db_path).expect("export_sqlite");
        let conn = Connection::open(&db_path).expect("open sqlite");

        let orphan_rules: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM smart_playlist_rules r
                 LEFT JOIN smart_playlist_rule_groups g
                   ON g.playlist_persistent_id = r.playlist_persistent_id
                  AND g.group_id = r.group_id
                 WHERE g.group_id IS NULL",
                [],
                |r| r.get(0),
            )
            .expect("count orphaned rule group refs");
        assert_eq!(orphan_rules, 0);

        let orphan_parents: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM smart_playlist_rule_groups g
                 LEFT JOIN smart_playlist_rule_groups p
                   ON p.playlist_persistent_id = g.playlist_persistent_id
                  AND p.group_id = g.parent_group_id
                 WHERE g.parent_group_id IS NOT NULL AND p.group_id IS NULL",
                [],
                |r| r.get(0),
            )
            .expect("count orphaned parent group refs");
        assert_eq!(orphan_parents, 0);

        for (pid, name, expected) in &cases {
            let reconstructed = load_smart_rule_tree(&conn, &pid.to_string());
            assert_eq!(
                &reconstructed, expected,
                "smart rule tree mismatch for playlist {name}"
            );
        }
    }
}
