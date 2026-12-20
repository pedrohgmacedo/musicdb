//! Unified relational export model shared by SQLite (`Library::export_sqlite`) and JSON (`Library::export_json`).
//!
//! Every exported table has a single flat `#[derive(serde::Serialize)]` row struct built via
//! exhaustive destructuring of the Layer 2 domain types in [`crate::model`]. Both
//! `Library::export_sqlite` (via `serde_rusqlite`) and `Library::export_json` (via `serde_json`)
//! serialize this exact same [`LibraryExport`] structure so column names, normalization, and
//! semantics stay 1:1 across both formats.
//!
//! # Export naming & type conventions
//! - All `jiff::Timestamp` fields (`date_*`) export as `date_*_utc` (RFC 3339 UTC strings).
//! - All injective wire-backed enums export as `<name>_raw` (integer) followed by `<name>` (`Display` text).
//! - Non-injective enums (`SortMode`, `PlaylistKind`, `SmartSelectionMethod`, `SmartConjunction`) export as `Display` text.
//! - Unsigned 64-bit integers (`u64`) are bit-cast to two's-complement signed `i64` for SQLite 64-bit `INTEGER` safety on untrusted inputs.
//! - Every row struct is completely flat (no nested structs or maps) for zero-copy named binding.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use jiff::Timestamp;
use serde::Serialize;

use crate::error::{MusicDbError, Result};
use crate::model::{
    Album, Artist, ArtworkCacheInfo, EqualizerPreset, Library, LibraryMetadata,
    PendingCloudDeletion, PersistentId, Playlist, PlaylistViewPreferences, SmartCondition,
    SmartPlaylistConfig, SmartPlaylistLimit, SmartRuleGroup, SmartRuleNode, SocialProfile, Track,
    TrackDrmInfo, TrackGaplessInfo, TrackSortModes, TrackVideoInfo,
};

/// Current exported relational schema revision written to SQLite `PRAGMA user_version`
/// and JSON `schema_version`.
pub const EXPORT_SCHEMA_VERSION: i32 = 5;

/// Reinterprets a 64-bit unsigned integer into SQLite's two's-complement 64-bit `INTEGER` (`i64`),
/// preserving bit patterns without failing on values above `i64::MAX`.
pub(crate) const fn u64_to_sqlite_i64(v: u64) -> i64 {
    i64::from_ne_bytes(v.to_ne_bytes())
}

pub(crate) fn temp_sibling_path(target: &Path, default_name: &str) -> PathBuf {
    static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);
    let parent = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let file_name = target.file_name().and_then(|s| s.to_str()).unwrap_or(default_name);
    let pid = std::process::id();
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    parent.join(format!(".{file_name}.{pid}.{seq}.tmp"))
}

pub(crate) fn write_file_atomic(target: &Path, bytes: &[u8], default_name: &str) -> Result<()> {
    let temp_path = temp_sibling_path(target, default_name);
    // Best-effort cleanup of any leftover temporary file from an interrupted process with the same PID.
    let _ = fs::remove_file(&temp_path);

    if let Err(err) = fs::write(&temp_path, bytes) {
        let _ = fs::remove_file(&temp_path);
        return Err(MusicDbError::Io(err));
    }

    if let Err(err) = fs::rename(&temp_path, target) {
        let _ = fs::remove_file(&temp_path);
        return Err(MusicDbError::Io(err));
    }

    Ok(())
}

/// Complete relational export of a [`Library`], mirroring `scripts/sqlite-schema.sql` 1:1.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LibraryExport<'a> {
    /// Export schema version ([`EXPORT_SCHEMA_VERSION`]).
    pub schema_version: i32,
    /// Single-row library metadata (`library_metadata` table).
    pub library_metadata: LibraryMetadataRow<'a>,
    /// Ordered visible column names for the global Songs view (`songs_visible_columns` table).
    pub songs_visible_columns: Vec<SongsVisibleColumnRow<'a>>,
    /// Album rows (`albums` table).
    pub albums: Vec<AlbumRow<'a>>,
    /// Artist rows (`artists` table).
    pub artists: Vec<ArtistRow<'a>>,
    /// Track rows (`tracks` table).
    pub tracks: Vec<TrackRow<'a>>,
    /// Normalized extra track string tags (`track_extra_strings` table).
    pub track_extra_strings: Vec<TrackExtraStringRow<'a>>,
    /// Playlist rows (`playlists` table).
    pub playlists: Vec<PlaylistRow<'a>>,
    /// Ordered playlist track memberships (`playlist_items` table).
    pub playlist_items: Vec<PlaylistItemRow>,
    /// Ordered visible column names per playlist (`playlist_visible_columns` table).
    pub playlist_visible_columns: Vec<PlaylistVisibleColumnRow<'a>>,
    /// Normalized smart playlist rule group tree nodes (`smart_playlist_rule_groups` table).
    pub smart_playlist_rule_groups: Vec<SmartRuleGroupRow>,
    /// Normalized smart playlist leaf rule conditions (`smart_playlist_rules` table).
    pub smart_playlist_rules: Vec<SmartRuleRow<'a>>,
    /// Social profile rows (`social_profiles` table).
    pub social_profiles: Vec<SocialProfileRow<'a>>,
    /// Pending offline iCloud Music Library deletion rows (`pending_cloud_deletions` table).
    pub pending_cloud_deletions: Vec<PendingCloudDeletionRow>,
}

/// Export row for the `library_metadata` table.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LibraryMetadataRow<'a> {
    /// Primary 64-bit Library Persistent ID.
    pub persistent_id: PersistentId,
    /// Original iTunes Library Persistent ID if migrated from `.itl`.
    pub itunes_persistent_id: Option<PersistentId>,
    /// Revision hash updated on every save.
    pub revision_hash: PersistentId,
    /// Total `.musicdb` file size in bytes.
    pub file_size: u32,
    /// Apple Music / iTunes application version string.
    pub app_version: &'a str,
    /// Binary format major version.
    pub format_major_version: u16,
    /// Binary format minor version.
    pub format_minor_version: u16,
    /// Raw `AMPLibraryAgent` library domain ID (`0` = Unspecified, `1` = Music, `2` = TV).
    pub library_domain_raw: u32,
    /// Human-readable `AMPLibraryAgent` library domain.
    pub library_domain: String,
    /// Number of `hsma` major sections declared in `hfma`.
    pub hsma_count: u32,
    /// Declared track count in `hfma`.
    pub declared_track_count: u32,
    /// Declared album count in `hfma`.
    pub declared_album_count: u32,
    /// Declared artist count in `hfma`.
    pub declared_artist_count: u32,
    /// Declared playlist count in `hfma`.
    pub declared_playlist_count: u32,
    /// Local timezone offset from UTC in seconds.
    pub timezone_offset_seconds: i32,
    /// Currently signed-in Apple Store account `dsid`.
    pub active_account_id: Option<i64>,
    /// iCloud Music Library owner Apple Store account `dsid`.
    pub cloud_library_account_id: Option<i64>,
    /// Store / `Jalisco` machine-authorized Apple Store account `dsid`.
    pub store_account_id: Option<i64>,
    /// Library modification UTC timestamp.
    pub date_modified_utc: Option<Timestamp>,
    /// Raw iCloud Music Library state wire value.
    pub cloud_library_state_raw: Option<u32>,
    /// Human-readable iCloud Music Library state.
    pub cloud_library_state: Option<String>,
    /// Last iCloud Music Library sync UTC timestamp.
    pub date_cloud_synced_utc: Option<Timestamp>,
    /// Monotonic iCloud Music Library database revision.
    pub cloud_database_revision: Option<u16>,
    /// Cloud purchase-history (`Jalisco`) last-modified UTC timestamp.
    pub date_cloud_purchase_history_modified_utc: Option<Timestamp>,
    /// Store / account (`Jalisco`) lease expiration UTC timestamp.
    pub date_account_lease_expires_utc: Option<Timestamp>,
    /// iCloud Music Library lease expiration UTC timestamp.
    pub date_cloud_library_lease_expires_utc: Option<Timestamp>,
    /// Cloud sync schema version.
    pub cloud_sync_schema_version: Option<u32>,
    /// Local library schema version.
    pub local_schema_version: Option<u32>,
    /// Server-side Apple Music account Cloud Library ID.
    pub cloud_library_id: Option<&'a str>,
    /// Local cloud sync session / registration ID.
    pub cloud_sync_session_id: Option<&'a str>,
    /// "Show Songs list checkboxes" preference.
    pub show_song_list_checkboxes: Option<bool>,
    /// "Keep Music Media folder organized" preference.
    pub keep_media_folder_organized: Option<bool>,
    /// "Copy files to Music Media folder when adding to library" preference.
    pub copy_files_to_media_folder: Option<bool>,
    /// Media folder `file://` URI.
    pub media_folder_uri: Option<&'a str>,
    /// Media folder filesystem path.
    pub media_folder_path: Option<&'a str>,
    /// Legacy `.itl` file path.
    pub imported_itl_path: Option<&'a str>,
    /// Global Songs view mode from `Songs.plist`.
    pub songs_view_as: Option<&'a str>,
    /// Global Songs primary sort field from `Songs.plist`.
    pub songs_sort_field: Option<&'a str>,
    /// Whether global Songs primary sort is ascending.
    pub songs_sort_ascending: Option<bool>,
}

/// Export row for the `songs_visible_columns` table.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SongsVisibleColumnRow<'a> {
    /// Zero-based display position in the Songs view column list.
    pub position: i64,
    /// Column name from `Songs.plist`.
    pub column_name: &'a str,
}

/// Export row for the `albums` table.
#[non_exhaustive]
#[expect(
    clippy::struct_excessive_bools,
    reason = "1:1 flat export row mirroring Album's orthogonal boolean flags"
)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AlbumRow<'a> {
    /// Album Persistent ID.
    pub persistent_id: PersistentId,
    /// Secondary / iTunes Album Persistent ID.
    pub itunes_persistent_id: Option<PersistentId>,
    /// Persistent ID of the representative track for this album.
    pub first_track_persistent_id: Option<PersistentId>,
    /// Album title.
    pub title: Option<&'a str>,
    /// Album artist or primary artist name.
    pub artist: Option<&'a str>,
    /// Explicit album artist name.
    pub album_artist: Option<&'a str>,
    /// Cloud album identifier.
    pub cloud_album_id: Option<&'a str>,
    /// Editorial notes / album description.
    pub editorial_notes: Option<&'a str>,
    /// Apple Music catalog genre.
    pub catalog_genre: Option<&'a str>,
    /// Animated motion artwork `.m3u8` URL.
    pub motion_artwork_url: Option<&'a str>,
    /// Motion artwork static preview image URL.
    pub motion_preview_frame_url: Option<&'a str>,
    /// Motion artwork token.
    pub motion_artwork_token: Option<&'a str>,
    /// Whether this album is a compilation.
    pub is_compilation: bool,
    /// TV show season number on Apple TV season containers.
    pub season_number: Option<u32>,
    /// Whether this album exists only via playlist references.
    pub playlist_only: bool,
    /// Raw catalog album type wire value.
    pub catalog_album_type_raw: u32,
    /// Human-readable catalog album type.
    pub catalog_album_type: String,
    /// Album star rating (`0..=100`).
    pub star_rating: u8,
    /// Album star rating on a `0..=5` star scale.
    pub stars: u8,
    /// Whether the album star rating is auto-computed from tracks.
    pub star_rating_is_computed: bool,
    /// Raw suggestion flag canonical code (`SuggestionFlag::raw`).
    pub suggestion_flag_raw: u16,
    /// Human-readable suggestion flag.
    pub suggestion_flag: String,
    /// Whether `suggestion_flag` has the `0x0100` locally-modified bit set.
    pub suggestion_locally_modified: bool,
    /// Suggestion flag modification UTC timestamp.
    pub date_suggestion_flag_modified_utc: Option<Timestamp>,
    /// Last played UTC timestamp.
    pub date_last_played_utc: Option<Timestamp>,
    /// Last cloud sync UTC timestamp.
    pub date_cloud_synced_utc: Option<Timestamp>,
    /// Release UTC timestamp.
    pub date_released_utc: Option<Timestamp>,
    /// Apple Music Store album Adam ID.
    pub apple_music_store_album_id: Option<i64>,
}

/// Export row for the `artists` table.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ArtistRow<'a> {
    /// Artist Persistent ID.
    pub persistent_id: PersistentId,
    /// Secondary / iTunes Artist Persistent ID.
    pub itunes_persistent_id: Option<PersistentId>,
    /// Artist display name.
    pub name: Option<&'a str>,
    /// Artist sort name.
    pub sort_name: Option<&'a str>,
    /// Cloud artist identifier.
    pub cloud_artist_id: Option<&'a str>,
    /// Whether this artist exists only via playlist references.
    pub playlist_only: bool,
    /// Raw suggestion flag canonical code (`SuggestionFlag::raw`).
    pub suggestion_flag_raw: u16,
    /// Human-readable suggestion flag.
    pub suggestion_flag: String,
    /// Whether `suggestion_flag` has the `0x0100` locally-modified bit set.
    pub suggestion_locally_modified: bool,
    /// Suggestion flag modification UTC timestamp.
    pub date_suggestion_flag_modified_utc: Option<Timestamp>,
    /// Last cloud sync UTC timestamp.
    pub date_cloud_synced_utc: Option<Timestamp>,
    /// Apple Music Store artist Adam ID.
    pub apple_music_store_artist_id: Option<i64>,
    /// Artwork UUID in `artwork.sqlite`.
    pub artwork_uuid: Option<&'a str>,
    /// Artwork cache source kind.
    pub artwork_source_kind: Option<u32>,
    /// Artwork cache state.
    pub artwork_cache_state: Option<u32>,
    /// Artwork cache size kind.
    pub artwork_size_kind: Option<u32>,
    /// Raw artwork cache image format wire value.
    pub artwork_image_format_raw: Option<u32>,
    /// Human-readable artwork cache image format.
    pub artwork_image_format: Option<String>,
    /// Artist artwork URL.
    pub artwork_url: Option<&'a str>,
}

/// Export row for the `tracks` table.
#[non_exhaustive]
#[expect(
    clippy::struct_excessive_bools,
    reason = "1:1 flat export row mirroring Track's orthogonal boolean flags"
)]
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TrackRow<'a> {
    /// Track Persistent ID.
    pub persistent_id: PersistentId,
    /// Track title.
    pub title: Option<&'a str>,
    /// Album title.
    pub album: Option<&'a str>,
    /// Artist name.
    pub artist: Option<&'a str>,
    /// Album artist name.
    pub album_artist: Option<&'a str>,
    /// Composer name.
    pub composer: Option<&'a str>,
    /// Genre name.
    pub genre: Option<&'a str>,
    /// Apple Store genre ID.
    pub store_genre_id: Option<u32>,
    /// File kind description string.
    pub kind: Option<&'a str>,
    /// User comments.
    pub comments: Option<&'a str>,
    /// Grouping tag.
    pub grouping: Option<&'a str>,
    /// Classical work name.
    pub work_name: Option<&'a str>,
    /// Classical movement name.
    pub movement_name: Option<&'a str>,
    /// Classical movement number.
    pub movement_number: u16,
    /// Total classical movements.
    pub movement_total: u16,
    /// Sort title.
    pub sort_title: Option<&'a str>,
    /// Sort album.
    pub sort_album: Option<&'a str>,
    /// Sort artist.
    pub sort_artist: Option<&'a str>,
    /// Sort album artist.
    pub sort_album_artist: Option<&'a str>,
    /// Sort composer.
    pub sort_composer: Option<&'a str>,
    /// Sort show.
    pub sort_show: Option<&'a str>,
    /// Sort mode for `sort_title`.
    pub sort_title_mode: String,
    /// Sort mode for `sort_album`.
    pub sort_album_mode: String,
    /// Sort mode for `sort_artist`.
    pub sort_artist_mode: String,
    /// Sort mode for `sort_album_artist`.
    pub sort_album_artist_mode: String,
    /// Sort mode for `sort_composer`.
    pub sort_composer_mode: String,
    /// Sort mode for `sort_show`.
    pub sort_show_mode: String,
    /// Track number on disc.
    pub track_number: u16,
    /// Total tracks on disc.
    pub track_total: u16,
    /// Disc number.
    pub disc_number: u16,
    /// Total discs in album.
    pub disc_total: u16,
    /// TV show season number.
    pub season_number: Option<u32>,
    /// TV show episode number / sort order.
    pub episode_number: Option<f32>,
    /// Release year.
    pub year: u32,
    /// Beats per minute.
    pub bpm: u16,
    /// Track duration in milliseconds.
    pub duration_ms: Option<u32>,
    /// File size in bytes.
    pub file_size: Option<u32>,
    /// Audio bit rate in kbps.
    pub bit_rate: Option<u32>,
    /// Whether the audio file uses variable bit rate.
    pub is_vbr: Option<bool>,
    /// Audio sample rate in Hz.
    pub sample_rate: Option<f32>,
    /// Audio channel count.
    pub audio_channel_count: Option<u16>,
    /// Container file type `FourCC`.
    pub file_type_fourcc: Option<&'a str>,
    /// Audio codec `FourCC`.
    pub codec_fourcc: Option<&'a str>,
    /// Video frame width in pixels.
    pub video_width: Option<u32>,
    /// Video frame height in pixels.
    pub video_height: Option<u32>,
    /// Video codec `FourCC`.
    pub video_codec_fourcc: Option<&'a str>,
    /// Video bit rate in kbps.
    pub video_bit_rate_kbps: Option<u32>,
    /// H.264/AVC profile IDC.
    pub video_avc_profile_idc: Option<u32>,
    /// H.264/AVC level IDC.
    pub video_avc_level_idc: Option<u32>,
    /// Video frame rate in milli-fps.
    pub video_frame_rate_milli: Option<u32>,
    /// Video color bit depth.
    pub video_color_bit_depth: Option<u32>,
    /// Volume adjustment (`-100..=100`).
    pub volume_adjustment: i32,
    /// Sound Check normalization value.
    pub normalization: Option<u32>,
    /// Gapless encoder delay in samples.
    pub gapless_encoder_delay: Option<u32>,
    /// Gapless encoder padding in samples.
    pub gapless_encoder_padding: Option<u32>,
    /// Gapless playback flags.
    pub gapless_playback_flags: Option<u32>,
    /// Gapless total audio samples.
    pub gapless_total_samples: Option<i64>,
    /// Gapless last-eight-frames byte offset.
    pub gapless_last_eight_frames_offset: Option<i64>,
    /// Raw equalizer preset string.
    pub equalizer_raw: Option<&'a str>,
    /// Numeric built-in equalizer preset ID.
    pub equalizer_preset_id: Option<u32>,
    /// Human-readable equalizer preset name.
    pub equalizer_name: Option<&'a str>,
    /// Track star rating (`0..=100`).
    pub star_rating: u8,
    /// Track star rating on a `0..=5` star scale.
    pub stars: u8,
    /// Raw suggestion flag canonical code (`SuggestionFlag::raw`).
    pub suggestion_flag_raw: u16,
    /// Human-readable suggestion flag.
    pub suggestion_flag: String,
    /// Whether `suggestion_flag` has the `0x0100` locally-modified bit set.
    pub suggestion_locally_modified: bool,
    /// Suggestion flag modification UTC timestamp.
    pub date_suggestion_flag_modified_utc: Option<Timestamp>,
    /// Whether the track is unchecked/disabled.
    pub disabled: bool,
    /// Whether the track is skipped when shuffling.
    pub skip_when_shuffling: bool,
    /// Whether the track has been played.
    pub has_been_played: bool,
    /// Whether playback position is remembered.
    pub remember_playback_position: bool,
    /// Whether composer is shown in all views.
    pub show_composer_in_all_views: bool,
    /// Whether work and movement tags are used for display.
    pub use_work_and_movement: bool,
    /// Whether the track's album is a compilation.
    pub album_is_compilation: bool,
    /// Whether the track is part of a gapless album.
    pub part_of_gapless_album: bool,
    /// Whether the track exists only via playlist references.
    pub playlist_only: bool,
    /// Whether the track was purchased from the iTunes Store.
    pub purchased: bool,
    /// Whether the track has custom lyrics.
    pub has_custom_lyrics: bool,
    /// Whether locally edited custom lyrics are pending upload to iCloud.
    pub has_pending_cloud_lyrics_upload: bool,
    /// Whether iCloud custom lyrics are pending download.
    pub has_pending_cloud_lyrics: bool,
    /// Whether local metadata changes have not synced to cloud.
    pub has_unsynced_local_changes: bool,
    /// Hash of custom lyrics text.
    pub custom_lyrics_hash: Option<u32>,
    /// Whether catalog time-synced lyrics exist.
    pub has_catalog_synced_lyrics: Option<bool>,
    /// Whether the track is iTunes Matched.
    pub is_itunes_matched: Option<bool>,
    /// Whether the track is from the Apple Music catalog.
    pub is_apple_music_catalog: Option<bool>,
    /// Whether the track is an Apple Digital Master.
    pub is_apple_digital_master: Option<bool>,
    /// Whether the track is currently unavailable in cloud.
    pub is_cloud_unavailable: Option<bool>,
    /// Whether the track is available in the Apple Music catalog.
    pub is_available_in_catalog: Option<bool>,
    /// Raw catalog audio traits bitmask.
    pub audio_traits_raw: u32,
    /// Human-readable catalog audio traits.
    pub audio_traits: String,
    /// Raw downloaded audio traits bitmask.
    pub downloaded_audio_traits_raw: u32,
    /// Human-readable downloaded audio traits.
    pub downloaded_audio_traits: String,
    /// Purchaser Apple Store account `dsid`.
    pub purchaser_account_id: Option<i64>,
    /// `FairPlay` DRM authorized Apple Store account `dsid`.
    pub drm_account_id: Option<i64>,
    /// `FairPlay` DRM platform word.
    pub drm_platform: Option<u32>,
    /// `FairPlay` DRM version restrictions.
    pub drm_version_restrictions: Option<u32>,
    /// iCloud Music Library track `sagaId`.
    pub cloud_saga_id: Option<i64>,
    /// Apple Music / iTunes Store track Adam ID.
    pub store_track_adam_id: Option<i64>,
    /// Apple Music Store album Adam ID.
    pub apple_music_store_album_id: Option<i64>,
    /// Apple Music Store artist Adam ID.
    pub apple_music_store_artist_id: Option<i64>,
    /// Apple Music Store album artist Adam ID.
    pub apple_music_store_album_artist_id: Option<i64>,
    /// Apple Storefront ID.
    pub storefront_id: Option<u32>,
    /// Purchaser Apple ID email.
    pub purchaser_email: Option<&'a str>,
    /// Purchaser full name.
    pub purchaser_name: Option<&'a str>,
    /// Raw downloaded state wire value.
    pub downloaded_state_raw: u8,
    /// Human-readable downloaded state.
    pub downloaded_state: String,
    /// Raw cloud status wire value.
    pub cloud_status_raw: u8,
    /// Human-readable cloud status.
    pub cloud_status: String,
    /// Cloud album identifier.
    pub cloud_album_id: Option<&'a str>,
    /// Cloud artist identifier.
    pub cloud_artist_id: Option<&'a str>,
    /// Cloud artwork URL.
    pub cloud_artwork_url: Option<&'a str>,
    /// Cloud artwork token.
    pub cloud_artwork_token: Option<&'a str>,
    /// Cloud artwork color palette values.
    pub cloud_artwork_color_values: Option<&'a str>,
    /// Cloud lyrics payload.
    pub cloud_lyrics: Option<&'a str>,
    /// Cloud lyrics token.
    pub cloud_lyrics_token: Option<&'a str>,
    /// Universal playback position key.
    pub universal_playback_position_key: Option<&'a str>,
    /// Cloud universal library track ID.
    pub cloud_universal_library_id: Option<&'a str>,
    /// Store redownload parameters string.
    pub redownload_params: Option<&'a str>,
    /// Raw content advisory wire value.
    pub content_advisory_raw: u8,
    /// Human-readable content advisory.
    pub content_advisory: String,
    /// Raw media type wire bitmask.
    pub media_type_raw: u32,
    /// Human-readable media type.
    pub media_type: String,
    /// Custom playback start offset in milliseconds.
    pub playback_start_ms: u32,
    /// Custom playback stop offset in milliseconds.
    pub playback_stop_ms: u32,
    /// Saved playback bookmark offset in milliseconds.
    pub playback_bookmark_ms: Option<u32>,
    /// User-visible play count.
    pub play_count: Option<u32>,
    /// Cumulative play count.
    pub true_play_count: Option<u32>,
    /// User-visible skip count.
    pub skip_count: Option<u32>,
    /// Cumulative skip count.
    pub true_skip_count: Option<u32>,
    /// Date added UTC timestamp.
    pub date_added_utc: Option<Timestamp>,
    /// Date modified UTC timestamp.
    pub date_modified_utc: Option<Timestamp>,
    /// Last played UTC timestamp.
    pub date_last_played_utc: Option<Timestamp>,
    /// Has-been-played modification UTC timestamp.
    pub date_has_been_played_modified_utc: Option<Timestamp>,
    /// Last skipped UTC timestamp.
    pub date_last_skipped_utc: Option<Timestamp>,
    /// Release UTC timestamp.
    pub date_released_utc: Option<Timestamp>,
    /// Purchase UTC timestamp.
    pub date_purchased_utc: Option<Timestamp>,
    /// Last cloud sync UTC timestamp.
    pub date_cloud_synced_utc: Option<Timestamp>,
    /// Local `file://` URL.
    pub file_url: Option<&'a str>,
    /// Legacy filesystem path.
    pub legacy_file_path: Option<&'a str>,
    /// Decoded macOS Security-Scoped Bookmark path.
    pub book_path: Option<&'a str>,
    /// Foreign key to `albums.persistent_id`.
    pub album_persistent_id: Option<PersistentId>,
    /// Foreign key to `artists.persistent_id`.
    pub artist_persistent_id: Option<PersistentId>,
    /// Artwork UUID in `artwork.sqlite`.
    pub artwork_uuid: Option<&'a str>,
    /// Artwork cache source kind.
    pub artwork_source_kind: Option<u32>,
    /// Artwork cache state.
    pub artwork_cache_state: Option<u32>,
    /// Artwork cache size kind.
    pub artwork_size_kind: Option<u32>,
    /// Raw artwork cache image format wire value.
    pub artwork_image_format_raw: Option<u32>,
    /// Human-readable artwork cache image format.
    pub artwork_image_format: Option<String>,
    /// Artwork item count.
    pub artwork_count: Option<u16>,
    /// Raw embedded artwork kind wire value.
    pub embedded_artwork_raw: Option<i16>,
    /// Human-readable embedded artwork kind.
    pub embedded_artwork: Option<String>,
    /// Total artwork size in bytes.
    pub artwork_total_size_bytes: Option<u32>,
    /// File folder count.
    pub file_folder_count: Option<u16>,
    /// Library folder count.
    pub library_folder_count: Option<u16>,
    /// International Standard Recording Code (ISRC).
    pub isrc: Option<&'a str>,
    /// Copyright notice string.
    pub copyright: Option<&'a str>,
}

/// Export row for the `track_extra_strings` table.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TrackExtraStringRow<'a> {
    /// Foreign key to `tracks.persistent_id`.
    pub track_persistent_id: PersistentId,
    /// Tier-2 extension string key (e.g. `"0x0010_narrator"`).
    pub key: &'a str,
    /// Extension string value.
    pub value: &'a str,
}

/// Export row for the `playlists` table.
#[non_exhaustive]
#[expect(
    clippy::struct_excessive_bools,
    reason = "1:1 flat export row mirroring Playlist's orthogonal boolean flags"
)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlaylistRow<'a> {
    /// Playlist Persistent ID.
    pub persistent_id: PersistentId,
    /// Parent folder Playlist Persistent ID.
    pub parent_persistent_id: Option<PersistentId>,
    /// Playlist name.
    pub name: Option<&'a str>,
    /// Playlist description.
    pub description: Option<&'a str>,
    /// Semantic playlist kind (`Display` text).
    pub kind: String,
    /// Whether this is the internal Master playlist.
    pub is_master: bool,
    /// Whether this playlist is a folder.
    pub is_folder: bool,
    /// Whether this playlist is a smart playlist.
    pub is_smart: bool,
    /// Whether this playlist is a subscribed Apple Music catalog playlist.
    pub is_subscribed: bool,
    /// "Show in My Profile and in Search" flag.
    pub show_in_profile_and_search: bool,
    /// Raw distinguished system playlist kind wire value.
    pub system_kind_raw: u16,
    /// Human-readable distinguished system playlist kind.
    pub system_kind: String,
    /// Raw suggestion flag canonical code (`SuggestionFlag::raw`).
    pub suggestion_flag_raw: u16,
    /// Human-readable suggestion flag.
    pub suggestion_flag: String,
    /// Whether `suggestion_flag` has the `0x0100` locally-modified bit set.
    pub suggestion_locally_modified: bool,
    /// Suggestion flag modification UTC timestamp.
    pub date_suggestion_flag_modified_utc: Option<Timestamp>,
    /// Creation UTC timestamp.
    pub date_created_utc: Option<Timestamp>,
    /// Modification UTC timestamp.
    pub date_modified_utc: Option<Timestamp>,
    /// Last played UTC timestamp.
    pub date_last_played_utc: Option<Timestamp>,
    /// Cloud publish / artwork generation UTC timestamp.
    pub date_cloud_published_utc: Option<Timestamp>,
    /// Date added UTC timestamp.
    pub date_added_utc: Option<Timestamp>,
    /// User-visible play count.
    pub play_count: u32,
    /// Cumulative play count.
    pub true_play_count: u32,
    /// Cloud refresh interval in seconds.
    pub refresh_interval_seconds: u32,
    /// Raw cloud share mode wire value.
    pub share_mode_raw: u32,
    /// Human-readable cloud share mode.
    pub share_mode: String,
    /// iCloud Music Library playlist `sagaId`.
    pub cloud_saga_id: Option<i64>,
    /// Universal library playlist ID (`pl.u-...`).
    pub universal_library_id: Option<&'a str>,
    /// Cloud playlist UUID.
    pub cloud_uuid: Option<&'a str>,
    /// Subscribed container URL.
    pub subscribed_container_url: Option<&'a str>,
    /// Curator / owner display name.
    pub owner_name: Option<&'a str>,
    /// Curator / owner identifier.
    pub owner_id: Option<&'a str>,
    /// Foreign key to `social_profiles.persistent_id`.
    pub author_social_profile_persistent_id: Option<PersistentId>,
    /// Cloud artwork URL.
    pub cloud_artwork_url: Option<&'a str>,
    /// Cloud artwork token.
    pub cloud_artwork_token: Option<&'a str>,
    /// Cloud playlist version SHA-256 hash.
    pub version_hash: Option<&'a str>,
    /// Animated motion artwork `.m3u8` URL.
    pub motion_artwork_url: Option<&'a str>,
    /// Motion artwork static preview image URL.
    pub motion_preview_frame_url: Option<&'a str>,
    /// Motion artwork token.
    pub motion_artwork_token: Option<&'a str>,
    /// Cover artwork recipe string.
    pub cover_artwork_recipe: Option<&'a str>,
    /// Personalized playlist group sort key.
    pub group_sort_key: Option<&'a str>,
    /// Artwork UUID in `artwork.sqlite`.
    pub artwork_uuid: Option<&'a str>,
    /// Artwork cache source kind.
    pub artwork_source_kind: Option<u32>,
    /// Artwork cache state.
    pub artwork_cache_state: Option<u32>,
    /// Artwork cache size kind.
    pub artwork_size_kind: Option<u32>,
    /// Raw artwork cache image format wire value.
    pub artwork_image_format_raw: Option<u32>,
    /// Human-readable artwork cache image format.
    pub artwork_image_format: Option<String>,
    /// Declared track count in `lpma` header.
    pub declared_track_count: u32,
    /// Smart playlist "Live updating" option.
    pub smart_live_updating: Option<bool>,
    /// Smart playlist "Match rules" option.
    pub smart_match_rules: Option<bool>,
    /// Smart playlist "Match only checked items" option.
    pub smart_match_only_checked_items: Option<bool>,
    /// Whether this smart playlist is a Genius playlist.
    pub smart_is_genius: Option<bool>,
    /// Smart playlist item/duration/size limit count.
    pub smart_limit_count: Option<u32>,
    /// Raw smart playlist limit unit wire value.
    pub smart_limit_unit_raw: Option<u8>,
    /// Human-readable smart playlist limit unit.
    pub smart_limit_unit: Option<String>,
    /// Human-readable smart playlist limit selection ordering.
    pub smart_limit_selection: Option<String>,
    /// Root smart rule group conjunction (`All` / `Any`).
    pub smart_conjunction: Option<String>,
    /// Playlist view mode from `Playlist_<ID>.plist`.
    pub view_as: Option<&'a str>,
    /// Playlist primary sort field from `Playlist_<ID>.plist`.
    pub sort_field: Option<&'a str>,
    /// Whether playlist primary sort is ascending.
    pub sort_ascending: Option<bool>,
}

/// Export row for the `playlist_items` table.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlaylistItemRow {
    /// Foreign key to `playlists.persistent_id`.
    pub playlist_persistent_id: PersistentId,
    /// Zero-based track position in the playlist.
    pub position: i64,
    /// Foreign key to `tracks.persistent_id`.
    pub track_persistent_id: PersistentId,
}

/// Export row for the `playlist_visible_columns` table.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlaylistVisibleColumnRow<'a> {
    /// Foreign key to `playlists.persistent_id`.
    pub playlist_persistent_id: PersistentId,
    /// Zero-based display position in the playlist column list.
    pub position: i64,
    /// Column name from `Playlist_<ID>.plist`.
    pub column_name: &'a str,
}

/// Export row for the `smart_playlist_rule_groups` table.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SmartRuleGroupRow {
    /// Foreign key to `playlists.persistent_id`.
    pub playlist_persistent_id: PersistentId,
    /// Playlist-local unique group ID (`0` for the root group).
    pub group_id: i64,
    /// Parent group ID (`None` for the root group).
    pub parent_group_id: Option<i64>,
    /// Zero-based sibling position within the parent group.
    pub position: i64,
    /// Nesting depth (`0` for the root group).
    pub depth: i64,
    /// Group logical conjunction (`All` / `Any`).
    pub conjunction: String,
    /// Whether this nested group is logically negated (`NOT`).
    pub negated: bool,
}

/// Export row for the `smart_playlist_rules` table.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SmartRuleRow<'a> {
    /// Foreign key to `playlists.persistent_id`.
    pub playlist_persistent_id: PersistentId,
    /// Zero-based sequential leaf rule index within the playlist.
    pub rule_index: i64,
    /// Foreign key to `smart_playlist_rule_groups.group_id` for this playlist.
    pub group_id: i64,
    /// Zero-based sibling position within `group_id`.
    pub position: i64,
    /// Raw `SLst` field ID (`SmartField::raw`).
    pub field_raw: u32,
    /// Human-readable target field name.
    pub field: String,
    /// Raw 32-bit comparison method bitflags.
    pub operator_raw: u32,
    /// Human-readable comparison operator name.
    pub operator: String,
    /// Human-readable summary of the condition.
    pub description: &'a str,
    /// JSON-serialized polymorphic [`crate::SmartRuleValue`] operand.
    pub value_json: String,
}

/// Export row for the `social_profiles` table.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SocialProfileRow<'a> {
    /// Social Profile Persistent ID.
    pub persistent_id: PersistentId,
    /// Public Apple Music profile ID.
    pub profile_id: Option<&'a str>,
    /// Display name.
    pub name: Option<&'a str>,
    /// Public `@handle`.
    pub handle: Option<&'a str>,
    /// Avatar identifier.
    pub avatar_id: Option<&'a str>,
    /// Avatar image URL.
    pub avatar_url: Option<&'a str>,
    /// Artwork UUID in `artwork.sqlite`.
    pub artwork_uuid: Option<&'a str>,
    /// Artwork cache source kind.
    pub artwork_source_kind: Option<u32>,
    /// Artwork cache state.
    pub artwork_cache_state: Option<u32>,
    /// Artwork cache size kind.
    pub artwork_size_kind: Option<u32>,
    /// Raw artwork cache image format wire value.
    pub artwork_image_format_raw: Option<u32>,
    /// Human-readable artwork cache image format.
    pub artwork_image_format: Option<String>,
}

/// Export row for the `pending_cloud_deletions` table.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PendingCloudDeletionRow {
    /// iCloud Music Library `sagaId` of the deleted track.
    pub cloud_saga_id: i64,
    /// Raw deletion kind wire value.
    pub kind_raw: u8,
    /// Human-readable deletion kind.
    pub kind: String,
}

// ---------------------------------------------------------------------------
// Exhaustive Layer 2 -> Layer 3 row constructors
// ---------------------------------------------------------------------------

#[derive(Default)]
struct ArtworkCacheColumns {
    source_kind: Option<u32>,
    cache_state: Option<u32>,
    size_kind: Option<u32>,
    image_format_raw: Option<u32>,
    image_format: Option<String>,
}

fn unpack_artwork_cache(ac: Option<&ArtworkCacheInfo>) -> ArtworkCacheColumns {
    match ac {
        Some(ArtworkCacheInfo {
            source_kind,
            cache_state,
            size_kind,
            image_format,
        }) => ArtworkCacheColumns {
            source_kind: Some(*source_kind),
            cache_state: Some(*cache_state),
            size_kind: Some(*size_kind),
            image_format_raw: Some(image_format.raw()),
            image_format: Some(image_format.to_string()),
        },
        None => ArtworkCacheColumns::default(),
    }
}

impl<'a> LibraryMetadataRow<'a> {
    #[expect(
        clippy::too_many_lines,
        reason = "1:1 exhaustive field projection for LibraryMetadata into LibraryMetadataRow"
    )]
    fn from_metadata(m: &'a LibraryMetadata) -> Self {
        let LibraryMetadata {
            persistent_id,
            itunes_persistent_id,
            revision_hash,
            file_size,
            app_version,
            format_major_version,
            format_minor_version,
            library_domain,
            hsma_count,
            declared_track_count,
            declared_album_count,
            declared_artist_count,
            declared_playlist_count,
            timezone_offset_seconds,
            active_account_id,
            cloud_library_account_id,
            store_account_id,
            date_modified,
            cloud_library_state,
            date_cloud_synced,
            cloud_database_revision,
            date_cloud_purchase_history_modified,
            date_account_lease_expires,
            date_cloud_library_lease_expires,
            cloud_sync_schema_version,
            local_schema_version,
            cloud_library_id,
            cloud_sync_session_id,
            show_song_list_checkboxes,
            keep_media_folder_organized,
            copy_files_to_media_folder,
            media_folder_uri,
            media_folder_path,
            imported_itl_path,
            songs_view_preferences,
        } = m;

        let (songs_view_as, songs_sort_field, songs_sort_ascending) = match songs_view_preferences {
            Some(PlaylistViewPreferences {
                view_as,
                sort_field,
                sort_ascending,
                visible_columns,
            }) => {
                // Normalized into `songs_visible_columns`.
                let _ = visible_columns;
                (view_as.as_deref(), sort_field.as_deref(), *sort_ascending)
            }
            None => (None, None, None),
        };

        Self {
            persistent_id: *persistent_id,
            itunes_persistent_id: *itunes_persistent_id,
            revision_hash: *revision_hash,
            file_size: *file_size,
            app_version: app_version.as_str(),
            format_major_version: *format_major_version,
            format_minor_version: *format_minor_version,
            library_domain_raw: library_domain.raw(),
            library_domain: library_domain.to_string(),
            hsma_count: *hsma_count,
            declared_track_count: *declared_track_count,
            declared_album_count: *declared_album_count,
            declared_artist_count: *declared_artist_count,
            declared_playlist_count: *declared_playlist_count,
            timezone_offset_seconds: *timezone_offset_seconds,
            active_account_id: active_account_id.map(u64_to_sqlite_i64),
            cloud_library_account_id: cloud_library_account_id.map(u64_to_sqlite_i64),
            store_account_id: store_account_id.map(u64_to_sqlite_i64),
            date_modified_utc: *date_modified,
            cloud_library_state_raw: cloud_library_state.map(crate::CloudLibraryState::raw),
            cloud_library_state: cloud_library_state.map(|s| s.to_string()),
            date_cloud_synced_utc: *date_cloud_synced,
            cloud_database_revision: *cloud_database_revision,
            date_cloud_purchase_history_modified_utc: *date_cloud_purchase_history_modified,
            date_account_lease_expires_utc: *date_account_lease_expires,
            date_cloud_library_lease_expires_utc: *date_cloud_library_lease_expires,
            cloud_sync_schema_version: *cloud_sync_schema_version,
            local_schema_version: *local_schema_version,
            cloud_library_id: cloud_library_id.as_deref(),
            cloud_sync_session_id: cloud_sync_session_id.as_deref(),
            show_song_list_checkboxes: *show_song_list_checkboxes,
            keep_media_folder_organized: *keep_media_folder_organized,
            copy_files_to_media_folder: *copy_files_to_media_folder,
            media_folder_uri: media_folder_uri.as_deref(),
            media_folder_path: media_folder_path.as_deref(),
            imported_itl_path: imported_itl_path.as_deref(),
            songs_view_as,
            songs_sort_field,
            songs_sort_ascending,
        }
    }
}

impl<'a> AlbumRow<'a> {
    fn from_album(a: &'a Album) -> Self {
        let stars = a.stars();
        let Album {
            persistent_id,
            itunes_persistent_id,
            first_track_persistent_id,
            title,
            artist,
            album_artist,
            cloud_album_id,
            editorial_notes,
            catalog_genre,
            motion_artwork_url,
            motion_preview_frame_url,
            motion_artwork_token,
            is_compilation,
            season_number,
            playlist_only,
            catalog_album_type,
            star_rating,
            star_rating_is_computed,
            suggestion_flag,
            suggestion_locally_modified,
            date_suggestion_flag_modified,
            date_last_played,
            date_cloud_synced,
            date_released,
            apple_music_store_album_id,
        } = a;

        Self {
            persistent_id: *persistent_id,
            itunes_persistent_id: *itunes_persistent_id,
            first_track_persistent_id: *first_track_persistent_id,
            title: title.as_deref(),
            artist: artist.as_deref(),
            album_artist: album_artist.as_deref(),
            cloud_album_id: cloud_album_id.as_deref(),
            editorial_notes: editorial_notes.as_deref(),
            catalog_genre: catalog_genre.as_deref(),
            motion_artwork_url: motion_artwork_url.as_deref(),
            motion_preview_frame_url: motion_preview_frame_url.as_deref(),
            motion_artwork_token: motion_artwork_token.as_deref(),
            is_compilation: *is_compilation,
            season_number: *season_number,
            playlist_only: *playlist_only,
            catalog_album_type_raw: catalog_album_type.raw(),
            catalog_album_type: catalog_album_type.to_string(),
            star_rating: *star_rating,
            stars,
            star_rating_is_computed: *star_rating_is_computed,
            suggestion_flag_raw: suggestion_flag.raw(),
            suggestion_flag: suggestion_flag.to_string(),
            suggestion_locally_modified: *suggestion_locally_modified,
            date_suggestion_flag_modified_utc: *date_suggestion_flag_modified,
            date_last_played_utc: *date_last_played,
            date_cloud_synced_utc: *date_cloud_synced,
            date_released_utc: *date_released,
            apple_music_store_album_id: apple_music_store_album_id.map(u64_to_sqlite_i64),
        }
    }
}

impl<'a> ArtistRow<'a> {
    fn from_artist(a: &'a Artist) -> Self {
        let Artist {
            persistent_id,
            itunes_persistent_id,
            name,
            sort_name,
            cloud_artist_id,
            playlist_only,
            suggestion_flag,
            suggestion_locally_modified,
            date_suggestion_flag_modified,
            date_cloud_synced,
            apple_music_store_artist_id,
            artwork_uuid,
            artwork_cache,
            artwork_url,
        } = a;

        let ArtworkCacheColumns {
            source_kind: artwork_source_kind,
            cache_state: artwork_cache_state,
            size_kind: artwork_size_kind,
            image_format_raw: artwork_image_format_raw,
            image_format: artwork_image_format,
        } = unpack_artwork_cache(artwork_cache.as_ref());

        Self {
            persistent_id: *persistent_id,
            itunes_persistent_id: *itunes_persistent_id,
            name: name.as_deref(),
            sort_name: sort_name.as_deref(),
            cloud_artist_id: cloud_artist_id.as_deref(),
            playlist_only: *playlist_only,
            suggestion_flag_raw: suggestion_flag.raw(),
            suggestion_flag: suggestion_flag.to_string(),
            suggestion_locally_modified: *suggestion_locally_modified,
            date_suggestion_flag_modified_utc: *date_suggestion_flag_modified,
            date_cloud_synced_utc: *date_cloud_synced,
            apple_music_store_artist_id: apple_music_store_artist_id.map(u64_to_sqlite_i64),
            artwork_uuid: artwork_uuid.as_deref(),
            artwork_source_kind,
            artwork_cache_state,
            artwork_size_kind,
            artwork_image_format_raw,
            artwork_image_format,
            artwork_url: artwork_url.as_deref(),
        }
    }
}

impl<'a> TrackRow<'a> {
    #[expect(
        clippy::too_many_lines,
        reason = "1:1 exhaustive field projection for Track into TrackRow"
    )]
    fn from_track(t: &'a Track) -> Self {
        let stars = t.stars();
        let Track {
            persistent_id,
            title,
            album,
            artist,
            album_artist,
            composer,
            genre,
            store_genre_id,
            kind,
            comments,
            grouping,
            work_name,
            movement_name,
            movement_number,
            movement_total,
            sort_title,
            sort_album,
            sort_artist,
            sort_album_artist,
            sort_composer,
            sort_show,
            sort_modes,
            track_number,
            track_total,
            disc_number,
            disc_total,
            season_number,
            episode_number,
            year,
            bpm,
            duration_ms,
            file_size,
            bit_rate,
            is_vbr,
            sample_rate,
            audio_channel_count,
            file_type_fourcc,
            codec_fourcc,
            video_info,
            volume_adjustment,
            normalization,
            gapless,
            equalizer_preset,
            star_rating,
            suggestion_flag,
            suggestion_locally_modified,
            date_suggestion_flag_modified,
            disabled,
            skip_when_shuffling,
            has_been_played,
            remember_playback_position,
            show_composer_in_all_views,
            use_work_and_movement,
            album_is_compilation,
            part_of_gapless_album,
            playlist_only,
            purchased,
            has_custom_lyrics,
            has_pending_cloud_lyrics_upload,
            has_pending_cloud_lyrics,
            has_unsynced_local_changes,
            custom_lyrics_hash,
            has_catalog_synced_lyrics,
            is_itunes_matched,
            is_apple_music_catalog,
            is_apple_digital_master,
            is_cloud_unavailable,
            is_available_in_catalog,
            audio_traits,
            downloaded_audio_traits,
            purchaser_account_id,
            drm,
            cloud_saga_id,
            store_track_adam_id,
            apple_music_store_album_id,
            apple_music_store_artist_id,
            apple_music_store_album_artist_id,
            storefront_id,
            purchaser_email,
            purchaser_name,
            downloaded_state,
            cloud_status,
            cloud_album_id,
            cloud_artist_id,
            cloud_artwork_url,
            cloud_artwork_token,
            cloud_artwork_color_values,
            cloud_lyrics,
            cloud_lyrics_token,
            universal_playback_position_key,
            cloud_universal_library_id,
            redownload_params,
            content_advisory,
            media_type,
            playback_start_ms,
            playback_stop_ms,
            playback_bookmark_ms,
            play_count,
            true_play_count,
            skip_count,
            true_skip_count,
            date_added,
            date_modified,
            date_last_played,
            date_has_been_played_modified,
            date_last_skipped,
            date_released,
            date_purchased,
            date_cloud_synced,
            file_url,
            legacy_file_path,
            book_path,
            album_persistent_id,
            artist_persistent_id,
            artwork_uuid,
            artwork_cache,
            artwork_count,
            embedded_artwork,
            artwork_total_size_bytes,
            file_folder_count,
            library_folder_count,
            isrc,
            copyright,
            extra_strings,
        } = t;
        // Normalized into `track_extra_strings`.
        let _ = extra_strings;

        let TrackSortModes {
            title: sort_title_mode,
            album: sort_album_mode,
            artist: sort_artist_mode,
            album_artist: sort_album_artist_mode,
            composer: sort_composer_mode,
            show: sort_show_mode,
        } = sort_modes;

        let (
            video_width,
            video_height,
            video_codec_fourcc,
            video_bit_rate_kbps,
            video_avc_profile_idc,
            video_avc_level_idc,
            video_frame_rate_milli,
            video_color_bit_depth,
        ) = match video_info {
            Some(TrackVideoInfo {
                width,
                height,
                codec_fourcc,
                video_bit_rate_kbps,
                avc_profile_idc,
                avc_level_idc,
                frame_rate_milli,
                color_bit_depth,
            }) => (
                Some(*width),
                Some(*height),
                codec_fourcc.as_deref(),
                Some(*video_bit_rate_kbps),
                Some(*avc_profile_idc),
                Some(*avc_level_idc),
                Some(*frame_rate_milli),
                Some(*color_bit_depth),
            ),
            None => (None, None, None, None, None, None, None, None),
        };

        let (
            gapless_encoder_delay,
            gapless_encoder_padding,
            gapless_playback_flags,
            gapless_total_samples,
            gapless_last_eight_frames_offset,
        ) = match gapless {
            Some(TrackGaplessInfo {
                encoder_delay,
                encoder_padding,
                flags,
                total_samples,
                last_eight_frames_offset,
            }) => (
                Some(*encoder_delay),
                Some(*encoder_padding),
                Some(*flags),
                Some(u64_to_sqlite_i64(*total_samples)),
                Some(u64_to_sqlite_i64(*last_eight_frames_offset)),
            ),
            None => (None, None, None, None, None),
        };

        let (equalizer_raw, equalizer_preset_id, equalizer_name) = match equalizer_preset {
            Some(EqualizerPreset {
                raw,
                preset_id,
                name,
            }) => (Some(raw.as_str()), *preset_id, Some(name.as_str())),
            None => (None, None, None),
        };

        let (drm_account_id, drm_platform, drm_version_restrictions) = match drm {
            Some(TrackDrmInfo {
                account_id,
                platform,
                version_restrictions,
            }) => (account_id.map(u64_to_sqlite_i64), Some(*platform), Some(*version_restrictions)),
            None => (None, None, None),
        };

        let ArtworkCacheColumns {
            source_kind: artwork_source_kind,
            cache_state: artwork_cache_state,
            size_kind: artwork_size_kind,
            image_format_raw: artwork_image_format_raw,
            image_format: artwork_image_format,
        } = unpack_artwork_cache(artwork_cache.as_ref());

        Self {
            persistent_id: *persistent_id,
            title: title.as_deref(),
            album: album.as_deref(),
            artist: artist.as_deref(),
            album_artist: album_artist.as_deref(),
            composer: composer.as_deref(),
            genre: genre.as_deref(),
            store_genre_id: *store_genre_id,
            kind: kind.as_deref(),
            comments: comments.as_deref(),
            grouping: grouping.as_deref(),
            work_name: work_name.as_deref(),
            movement_name: movement_name.as_deref(),
            movement_number: *movement_number,
            movement_total: *movement_total,
            sort_title: sort_title.as_deref(),
            sort_album: sort_album.as_deref(),
            sort_artist: sort_artist.as_deref(),
            sort_album_artist: sort_album_artist.as_deref(),
            sort_composer: sort_composer.as_deref(),
            sort_show: sort_show.as_deref(),
            sort_title_mode: sort_title_mode.to_string(),
            sort_album_mode: sort_album_mode.to_string(),
            sort_artist_mode: sort_artist_mode.to_string(),
            sort_album_artist_mode: sort_album_artist_mode.to_string(),
            sort_composer_mode: sort_composer_mode.to_string(),
            sort_show_mode: sort_show_mode.to_string(),
            track_number: *track_number,
            track_total: *track_total,
            disc_number: *disc_number,
            disc_total: *disc_total,
            season_number: *season_number,
            episode_number: *episode_number,
            year: *year,
            bpm: *bpm,
            duration_ms: *duration_ms,
            file_size: *file_size,
            bit_rate: *bit_rate,
            is_vbr: *is_vbr,
            sample_rate: *sample_rate,
            audio_channel_count: *audio_channel_count,
            file_type_fourcc: file_type_fourcc.as_deref(),
            codec_fourcc: codec_fourcc.as_deref(),
            video_width,
            video_height,
            video_codec_fourcc,
            video_bit_rate_kbps,
            video_avc_profile_idc,
            video_avc_level_idc,
            video_frame_rate_milli,
            video_color_bit_depth,
            volume_adjustment: *volume_adjustment,
            normalization: *normalization,
            gapless_encoder_delay,
            gapless_encoder_padding,
            gapless_playback_flags,
            gapless_total_samples,
            gapless_last_eight_frames_offset,
            equalizer_raw,
            equalizer_preset_id,
            equalizer_name,
            star_rating: *star_rating,
            stars,
            suggestion_flag_raw: suggestion_flag.raw(),
            suggestion_flag: suggestion_flag.to_string(),
            suggestion_locally_modified: *suggestion_locally_modified,
            date_suggestion_flag_modified_utc: *date_suggestion_flag_modified,
            disabled: *disabled,
            skip_when_shuffling: *skip_when_shuffling,
            has_been_played: *has_been_played,
            remember_playback_position: *remember_playback_position,
            show_composer_in_all_views: *show_composer_in_all_views,
            use_work_and_movement: *use_work_and_movement,
            album_is_compilation: *album_is_compilation,
            part_of_gapless_album: *part_of_gapless_album,
            playlist_only: *playlist_only,
            purchased: *purchased,
            has_custom_lyrics: *has_custom_lyrics,
            has_pending_cloud_lyrics_upload: *has_pending_cloud_lyrics_upload,
            has_pending_cloud_lyrics: *has_pending_cloud_lyrics,
            has_unsynced_local_changes: *has_unsynced_local_changes,
            custom_lyrics_hash: *custom_lyrics_hash,
            has_catalog_synced_lyrics: *has_catalog_synced_lyrics,
            is_itunes_matched: *is_itunes_matched,
            is_apple_music_catalog: *is_apple_music_catalog,
            is_apple_digital_master: *is_apple_digital_master,
            is_cloud_unavailable: *is_cloud_unavailable,
            is_available_in_catalog: *is_available_in_catalog,
            audio_traits_raw: audio_traits.bits(),
            audio_traits: audio_traits.to_string(),
            downloaded_audio_traits_raw: downloaded_audio_traits.bits(),
            downloaded_audio_traits: downloaded_audio_traits.to_string(),
            purchaser_account_id: purchaser_account_id.map(u64_to_sqlite_i64),
            drm_account_id,
            drm_platform,
            drm_version_restrictions,
            cloud_saga_id: cloud_saga_id.map(u64_to_sqlite_i64),
            store_track_adam_id: store_track_adam_id.map(u64_to_sqlite_i64),
            apple_music_store_album_id: apple_music_store_album_id.map(u64_to_sqlite_i64),
            apple_music_store_artist_id: apple_music_store_artist_id.map(u64_to_sqlite_i64),
            apple_music_store_album_artist_id: apple_music_store_album_artist_id
                .map(u64_to_sqlite_i64),
            storefront_id: *storefront_id,
            purchaser_email: purchaser_email.as_deref(),
            purchaser_name: purchaser_name.as_deref(),
            downloaded_state_raw: downloaded_state.raw(),
            downloaded_state: downloaded_state.to_string(),
            cloud_status_raw: cloud_status.raw(),
            cloud_status: cloud_status.to_string(),
            cloud_album_id: cloud_album_id.as_deref(),
            cloud_artist_id: cloud_artist_id.as_deref(),
            cloud_artwork_url: cloud_artwork_url.as_deref(),
            cloud_artwork_token: cloud_artwork_token.as_deref(),
            cloud_artwork_color_values: cloud_artwork_color_values.as_deref(),
            cloud_lyrics: cloud_lyrics.as_deref(),
            cloud_lyrics_token: cloud_lyrics_token.as_deref(),
            universal_playback_position_key: universal_playback_position_key.as_deref(),
            cloud_universal_library_id: cloud_universal_library_id.as_deref(),
            redownload_params: redownload_params.as_deref(),
            content_advisory_raw: content_advisory.raw(),
            content_advisory: content_advisory.to_string(),
            media_type_raw: media_type.raw(),
            media_type: media_type.to_string(),
            playback_start_ms: *playback_start_ms,
            playback_stop_ms: *playback_stop_ms,
            playback_bookmark_ms: *playback_bookmark_ms,
            play_count: *play_count,
            true_play_count: *true_play_count,
            skip_count: *skip_count,
            true_skip_count: *true_skip_count,
            date_added_utc: *date_added,
            date_modified_utc: *date_modified,
            date_last_played_utc: *date_last_played,
            date_has_been_played_modified_utc: *date_has_been_played_modified,
            date_last_skipped_utc: *date_last_skipped,
            date_released_utc: *date_released,
            date_purchased_utc: *date_purchased,
            date_cloud_synced_utc: *date_cloud_synced,
            file_url: file_url.as_deref(),
            legacy_file_path: legacy_file_path.as_deref(),
            book_path: book_path.as_deref(),
            album_persistent_id: *album_persistent_id,
            artist_persistent_id: *artist_persistent_id,
            artwork_uuid: artwork_uuid.as_deref(),
            artwork_source_kind,
            artwork_cache_state,
            artwork_size_kind,
            artwork_image_format_raw,
            artwork_image_format,
            artwork_count: *artwork_count,
            embedded_artwork_raw: embedded_artwork.map(crate::EmbeddedArtworkKind::raw),
            embedded_artwork: embedded_artwork.map(|k| k.to_string()),
            artwork_total_size_bytes: *artwork_total_size_bytes,
            file_folder_count: *file_folder_count,
            library_folder_count: *library_folder_count,
            isrc: isrc.as_deref(),
            copyright: copyright.as_deref(),
        }
    }
}

impl<'a> PlaylistRow<'a> {
    #[expect(
        clippy::too_many_lines,
        reason = "1:1 exhaustive field projection for Playlist into PlaylistRow"
    )]
    fn from_playlist(p: &'a Playlist) -> Self {
        let Playlist {
            persistent_id,
            parent_persistent_id,
            name,
            description,
            kind,
            is_master,
            is_folder,
            is_smart,
            is_subscribed,
            show_in_profile_and_search,
            system_kind,
            suggestion_flag,
            suggestion_locally_modified,
            date_suggestion_flag_modified,
            date_created,
            date_modified,
            date_last_played,
            date_cloud_published,
            date_added,
            play_count,
            true_play_count,
            refresh_interval_seconds,
            share_mode,
            cloud_saga_id,
            universal_library_id,
            cloud_uuid,
            subscribed_container_url,
            owner_name,
            owner_id,
            author_social_profile_persistent_id,
            cloud_artwork_url,
            cloud_artwork_token,
            version_hash,
            motion_artwork_url,
            motion_preview_frame_url,
            motion_artwork_token,
            cover_artwork_recipe,
            group_sort_key,
            artwork_uuid,
            artwork_cache,
            declared_track_count,
            track_persistent_ids,
            child_playlist_persistent_ids,
            smart_playlist,
            view_preferences,
        } = p;
        // Normalized into `playlist_items`.
        let _ = track_persistent_ids;
        // Inverse hierarchy derived from `playlists.parent_persistent_id`.
        let _ = child_playlist_persistent_ids;

        let ArtworkCacheColumns {
            source_kind: artwork_source_kind,
            cache_state: artwork_cache_state,
            size_kind: artwork_size_kind,
            image_format_raw: artwork_image_format_raw,
            image_format: artwork_image_format,
        } = unpack_artwork_cache(artwork_cache.as_ref());

        let (
            smart_live_updating,
            smart_match_rules,
            smart_match_only_checked_items,
            smart_is_genius,
            smart_limit_count,
            smart_limit_unit_raw,
            smart_limit_unit,
            smart_limit_selection,
            smart_conjunction,
        ) = match smart_playlist {
            Some(SmartPlaylistConfig {
                live_updating,
                match_rules,
                match_only_checked_items,
                is_genius,
                limit,
                rule_group,
            }) => {
                let (limit_count, limit_unit_raw, limit_unit, limit_selection) = match limit {
                    Some(SmartPlaylistLimit {
                        count,
                        unit,
                        selection,
                    }) => (
                        Some(*count),
                        Some(unit.raw()),
                        Some(unit.to_string()),
                        Some(selection.to_string()),
                    ),
                    None => (None, None, None, None),
                };
                (
                    Some(*live_updating),
                    Some(*match_rules),
                    Some(*match_only_checked_items),
                    Some(*is_genius),
                    limit_count,
                    limit_unit_raw,
                    limit_unit,
                    limit_selection,
                    rule_group.as_ref().map(|g| g.conjunction.to_string()),
                )
            }
            None => (None, None, None, None, None, None, None, None, None),
        };

        let (view_as, sort_field, sort_ascending) = match view_preferences {
            Some(PlaylistViewPreferences {
                view_as,
                sort_field,
                sort_ascending,
                visible_columns,
            }) => {
                // Normalized into `playlist_visible_columns`.
                let _ = visible_columns;
                (view_as.as_deref(), sort_field.as_deref(), *sort_ascending)
            }
            None => (None, None, None),
        };

        Self {
            persistent_id: *persistent_id,
            parent_persistent_id: *parent_persistent_id,
            name: name.as_deref(),
            description: description.as_deref(),
            kind: kind.to_string(),
            is_master: *is_master,
            is_folder: *is_folder,
            is_smart: *is_smart,
            is_subscribed: *is_subscribed,
            show_in_profile_and_search: *show_in_profile_and_search,
            system_kind_raw: system_kind.raw(),
            system_kind: system_kind.to_string(),
            suggestion_flag_raw: suggestion_flag.raw(),
            suggestion_flag: suggestion_flag.to_string(),
            suggestion_locally_modified: *suggestion_locally_modified,
            date_suggestion_flag_modified_utc: *date_suggestion_flag_modified,
            date_created_utc: *date_created,
            date_modified_utc: *date_modified,
            date_last_played_utc: *date_last_played,
            date_cloud_published_utc: *date_cloud_published,
            date_added_utc: *date_added,
            play_count: *play_count,
            true_play_count: *true_play_count,
            refresh_interval_seconds: *refresh_interval_seconds,
            share_mode_raw: share_mode.raw(),
            share_mode: share_mode.to_string(),
            cloud_saga_id: cloud_saga_id.map(u64_to_sqlite_i64),
            universal_library_id: universal_library_id.as_deref(),
            cloud_uuid: cloud_uuid.as_deref(),
            subscribed_container_url: subscribed_container_url.as_deref(),
            owner_name: owner_name.as_deref(),
            owner_id: owner_id.as_deref(),
            author_social_profile_persistent_id: *author_social_profile_persistent_id,
            cloud_artwork_url: cloud_artwork_url.as_deref(),
            cloud_artwork_token: cloud_artwork_token.as_deref(),
            version_hash: version_hash.as_deref(),
            motion_artwork_url: motion_artwork_url.as_deref(),
            motion_preview_frame_url: motion_preview_frame_url.as_deref(),
            motion_artwork_token: motion_artwork_token.as_deref(),
            cover_artwork_recipe: cover_artwork_recipe.as_deref(),
            group_sort_key: group_sort_key.as_deref(),
            artwork_uuid: artwork_uuid.as_deref(),
            artwork_source_kind,
            artwork_cache_state,
            artwork_size_kind,
            artwork_image_format_raw,
            artwork_image_format,
            declared_track_count: *declared_track_count,
            smart_live_updating,
            smart_match_rules,
            smart_match_only_checked_items,
            smart_is_genius,
            smart_limit_count,
            smart_limit_unit_raw,
            smart_limit_unit,
            smart_limit_selection,
            smart_conjunction,
            view_as,
            sort_field,
            sort_ascending,
        }
    }
}

impl<'a> SocialProfileRow<'a> {
    fn from_social_profile(sp: &'a SocialProfile) -> Self {
        let SocialProfile {
            persistent_id,
            profile_id,
            name,
            handle,
            avatar_id,
            avatar_url,
            artwork_uuid,
            artwork_cache,
        } = sp;

        let ArtworkCacheColumns {
            source_kind: artwork_source_kind,
            cache_state: artwork_cache_state,
            size_kind: artwork_size_kind,
            image_format_raw: artwork_image_format_raw,
            image_format: artwork_image_format,
        } = unpack_artwork_cache(artwork_cache.as_ref());

        Self {
            persistent_id: *persistent_id,
            profile_id: profile_id.as_deref(),
            name: name.as_deref(),
            handle: handle.as_deref(),
            avatar_id: avatar_id.as_deref(),
            avatar_url: avatar_url.as_deref(),
            artwork_uuid: artwork_uuid.as_deref(),
            artwork_source_kind,
            artwork_cache_state,
            artwork_size_kind,
            artwork_image_format_raw,
            artwork_image_format,
        }
    }
}

impl PendingCloudDeletionRow {
    fn from_deletion(d: &PendingCloudDeletion) -> Self {
        let PendingCloudDeletion {
            cloud_saga_id,
            kind,
        } = d;
        Self {
            cloud_saga_id: u64_to_sqlite_i64(*cloud_saga_id),
            kind_raw: kind.raw(),
            kind: kind.to_string(),
        }
    }
}

#[derive(Clone, Copy)]
struct GroupPlacement {
    group_id: i64,
    parent_group_id: Option<i64>,
    position: i64,
    depth: i64,
}

struct SmartRuleCollector<'b, 'a> {
    playlist_persistent_id: PersistentId,
    groups: &'b mut Vec<SmartRuleGroupRow>,
    rules: &'b mut Vec<SmartRuleRow<'a>>,
    rule_index: i64,
    next_group_id: i64,
}

impl<'a> SmartRuleCollector<'_, 'a> {
    fn collect_group(
        &mut self,
        group: &'a SmartRuleGroup,
        placement: GroupPlacement,
    ) -> Result<()> {
        let SmartRuleGroup {
            conjunction,
            negated,
            rules,
        } = group;

        self.groups.push(SmartRuleGroupRow {
            playlist_persistent_id: self.playlist_persistent_id,
            group_id: placement.group_id,
            parent_group_id: placement.parent_group_id,
            position: placement.position,
            depth: placement.depth,
            conjunction: conjunction.to_string(),
            negated: *negated,
        });

        for (pos, node) in rules.iter().enumerate() {
            let pos_i64 = i64::try_from(pos).unwrap_or(i64::MAX);
            match node {
                SmartRuleNode::Group(sub) => {
                    let child_group_id = self.next_group_id;
                    self.next_group_id = self.next_group_id.saturating_add(1);
                    self.collect_group(
                        sub,
                        GroupPlacement {
                            group_id: child_group_id,
                            parent_group_id: Some(placement.group_id),
                            position: pos_i64,
                            depth: placement.depth.saturating_add(1),
                        },
                    )?;
                }
                SmartRuleNode::Condition(cond) => {
                    let SmartCondition {
                        field,
                        operator,
                        comparison_raw,
                        value,
                        description,
                    } = cond;
                    let value_json = serde_json::to_string(value)?;
                    self.rules.push(SmartRuleRow {
                        playlist_persistent_id: self.playlist_persistent_id,
                        rule_index: self.rule_index,
                        group_id: placement.group_id,
                        position: pos_i64,
                        field_raw: field.raw(),
                        field: field.to_string(),
                        operator_raw: *comparison_raw,
                        operator: operator.to_string(),
                        description: description.as_str(),
                        value_json,
                    });
                    self.rule_index = self.rule_index.saturating_add(1);
                }
            }
        }

        Ok(())
    }
}

struct PlaylistChildren<'a> {
    items: Vec<PlaylistItemRow>,
    visible_columns: Vec<PlaylistVisibleColumnRow<'a>>,
    rule_groups: Vec<SmartRuleGroupRow>,
    rules: Vec<SmartRuleRow<'a>>,
}

fn collect_playlist_children(playlists: &[Playlist]) -> Result<PlaylistChildren<'_>> {
    let mut items = Vec::new();
    let mut visible_columns = Vec::new();
    let mut rule_groups = Vec::new();
    let mut rules = Vec::new();

    for p in playlists {
        for (pos, &track_persistent_id) in p.track_persistent_ids.iter().enumerate() {
            items.push(PlaylistItemRow {
                playlist_persistent_id: p.persistent_id,
                position: i64::try_from(pos).unwrap_or(i64::MAX),
                track_persistent_id,
            });
        }

        if let Some(vp) = &p.view_preferences {
            for (pos, col) in vp.visible_columns.iter().enumerate() {
                visible_columns.push(PlaylistVisibleColumnRow {
                    playlist_persistent_id: p.persistent_id,
                    position: i64::try_from(pos).unwrap_or(i64::MAX),
                    column_name: col.as_str(),
                });
            }
        }

        if let Some(smart) = &p.smart_playlist
            && let Some(group) = &smart.rule_group
        {
            let mut collector = SmartRuleCollector {
                playlist_persistent_id: p.persistent_id,
                groups: &mut rule_groups,
                rules: &mut rules,
                rule_index: 0,
                next_group_id: 1,
            };
            collector.collect_group(
                group,
                GroupPlacement {
                    group_id: 0,
                    parent_group_id: None,
                    position: 0,
                    depth: 0,
                },
            )?;
        }
    }

    Ok(PlaylistChildren {
        items,
        visible_columns,
        rule_groups,
        rules,
    })
}

impl Library {
    /// Projects this [`Library`] into the unified relational [`LibraryExport`] structure
    /// shared 1:1 by [`Self::export_sqlite`] and [`Self::export_json`].
    ///
    /// # Errors
    /// Returns [`MusicDbError::Json`] if serializing a smart playlist rule operand fails.
    pub fn to_export(&self) -> Result<LibraryExport<'_>> {
        let library_metadata = LibraryMetadataRow::from_metadata(&self.metadata);
        let songs_visible_columns =
            self.metadata.songs_view_preferences.as_ref().map_or_default(|vp| {
                vp.visible_columns
                    .iter()
                    .enumerate()
                    .map(|(pos, col)| SongsVisibleColumnRow {
                        position: i64::try_from(pos).unwrap_or(i64::MAX),
                        column_name: col.as_str(),
                    })
                    .collect()
            });

        let albums = self.albums.iter().map(AlbumRow::from_album).collect();
        let artists = self.artists.iter().map(ArtistRow::from_artist).collect();
        let tracks = self.tracks.iter().map(TrackRow::from_track).collect();

        let mut track_extra_strings = Vec::new();
        for t in &self.tracks {
            for (k, v) in &t.extra_strings {
                track_extra_strings.push(TrackExtraStringRow {
                    track_persistent_id: t.persistent_id,
                    key: k.as_str(),
                    value: v.as_str(),
                });
            }
        }

        let playlists = self.playlists.iter().map(PlaylistRow::from_playlist).collect();
        let PlaylistChildren {
            items: playlist_items,
            visible_columns: playlist_visible_columns,
            rule_groups: smart_playlist_rule_groups,
            rules: smart_playlist_rules,
        } = collect_playlist_children(&self.playlists)?;

        let social_profiles = self
            .social_profiles
            .iter()
            .map(SocialProfileRow::from_social_profile)
            .collect();
        let pending_cloud_deletions = self
            .pending_cloud_deletions
            .iter()
            .map(PendingCloudDeletionRow::from_deletion)
            .collect();

        Ok(LibraryExport {
            schema_version: EXPORT_SCHEMA_VERSION,
            library_metadata,
            songs_visible_columns,
            albums,
            artists,
            tracks,
            track_extra_strings,
            playlists,
            playlist_items,
            playlist_visible_columns,
            smart_playlist_rule_groups,
            smart_playlist_rules,
            social_profiles,
            pending_cloud_deletions,
        })
    }

    /// Serializes the unified relational [`LibraryExport`] to a pretty-printed JSON string.
    ///
    /// # Errors
    /// Returns [`MusicDbError::Json`] if JSON serialization fails.
    pub fn to_export_json_pretty(&self) -> Result<String> {
        let export = self.to_export()?;
        Ok(serde_json::to_string_pretty(&export)?)
    }

    /// Serializes the unified relational [`LibraryExport`] to a compact JSON string.
    ///
    /// # Errors
    /// Returns [`MusicDbError::Json`] if JSON serialization fails.
    pub fn to_export_json_compact(&self) -> Result<String> {
        let export = self.to_export()?;
        Ok(serde_json::to_string(&export)?)
    }

    /// Exports the unified relational [`LibraryExport`] as pretty-printed JSON to `path` atomically.
    ///
    /// # Errors
    /// Returns [`MusicDbError`] if serialization or atomic file replacement fails.
    pub fn export_json(&self, path: impl AsRef<Path>) -> Result<()> {
        let json = self.to_export_json_pretty()?;
        write_file_atomic(path.as_ref(), json.as_bytes(), "library.json")
    }
}
