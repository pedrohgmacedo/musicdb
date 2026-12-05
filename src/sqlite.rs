//! Normalized SQLite database exporter (`Library::export_sqlite`).

use std::collections::HashSet;
use std::fmt::{self, Write as _};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use jiff::Timestamp;
use rusqlite::{Connection, Statement, Transaction, params};
use serde::Serialize;

use crate::error::{MusicDbError, Result};
use crate::model::{
    Album, Artist, ArtworkCacheInfo, DistinguishedPlaylistKind, EqualizerPreset, Library,
    LibraryMetadata, PendingCloudDeletion, PersistentId, Playlist, PlaylistViewPreferences,
    SmartCondition, SmartPlaylistConfig, SmartPlaylistLimit, SmartRuleGroup, SmartRuleNode,
    SocialProfile, Track, TrackDrmInfo, TrackGaplessInfo, TrackSortModes, TrackVideoInfo,
};

/// Current exported SQLite schema revision written to `PRAGMA user_version`.
pub const SQLITE_SCHEMA_VERSION: i32 = 2;

/// Reinterprets a 64-bit unsigned integer into SQLite's two's-complement 64-bit `INTEGER` (`i64`),
/// preserving sentinel bit patterns such as `0xFFFF_FFFF_FFFF_FFFD` (`-3` on Apple Music catalog `sagaId`s).
const fn u64_to_sqlite_i64(v: u64) -> i64 {
    i64::from_ne_bytes(v.to_ne_bytes())
}

const fn hex_nibble(nibble: u8) -> u8 {
    match nibble & 0x0F {
        n @ 0..=9 => b'0' + n,
        n => b'A' + (n - 10),
    }
}

/// Formats a [`PersistentId`] into a stack-allocated 16-byte uppercase hex buffer without allocating.
fn format_persistent_id_hex(id: PersistentId) -> [u8; 16] {
    let mut buf = [0u8; 16];
    let (chunks, _) = buf.as_chunks_mut::<2>();
    for (byte, [hi, lo]) in id.0.to_be_bytes().into_iter().zip(chunks) {
        *hi = hex_nibble(byte >> 4);
        *lo = hex_nibble(byte & 0x0F);
    }
    buf
}

fn persistent_id_as_str(buf: &[u8; 16]) -> rusqlite::Result<&str> {
    std::str::from_utf8(buf).map_err(|err| rusqlite::Error::ToSqlConversionFailure(Box::new(err)))
}

fn temp_sibling_sqlite_path(target: &Path) -> PathBuf {
    static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);
    let parent = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let file_name = target
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("library.sqlite");
    let pid = std::process::id();
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    parent.join(format!(".{file_name}.{pid}.{seq}.tmp"))
}

// ---------------------------------------------------------------------------
// Internal zero-cost ColumnSink / OptionalSink SQLite projection machinery
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SqlType {
    Integer,
    Real,
    Text,
}

impl SqlType {
    const fn as_sql(self) -> &'static str {
        match self {
            Self::Integer => "INTEGER",
            Self::Real => "REAL",
            Self::Text => "TEXT",
        }
    }
}

trait SqlCell {
    const SQL_TYPE: SqlType;
    const NOT_NULL: bool;

    fn bind(&self, stmt: &mut Statement<'_>, idx: usize) -> rusqlite::Result<()>;
}

impl<T: SqlCell + ?Sized> SqlCell for &T {
    const SQL_TYPE: SqlType = T::SQL_TYPE;
    const NOT_NULL: bool = T::NOT_NULL;

    fn bind(&self, stmt: &mut Statement<'_>, idx: usize) -> rusqlite::Result<()> {
        (**self).bind(stmt, idx)
    }
}

impl<T: SqlCell> SqlCell for Option<T> {
    const SQL_TYPE: SqlType = T::SQL_TYPE;
    const NOT_NULL: bool = false;

    fn bind(&self, stmt: &mut Statement<'_>, idx: usize) -> rusqlite::Result<()> {
        match self {
            Some(v) => v.bind(stmt, idx),
            None => stmt.raw_bind_parameter(idx, rusqlite::types::Null),
        }
    }
}

macro_rules! impl_int_sql_cell {
    ($($ty:ty),+ $(,)?) => {
        $(
            impl SqlCell for $ty {
                const SQL_TYPE: SqlType = SqlType::Integer;
                const NOT_NULL: bool = true;

                fn bind(&self, stmt: &mut Statement<'_>, idx: usize) -> rusqlite::Result<()> {
                    stmt.raw_bind_parameter(idx, i64::from(*self))
                }
            }
        )+
    };
}

impl_int_sql_cell!(i8, i16, i32, i64, u8, u16, u32);

impl SqlCell for u64 {
    const SQL_TYPE: SqlType = SqlType::Integer;
    const NOT_NULL: bool = true;

    fn bind(&self, stmt: &mut Statement<'_>, idx: usize) -> rusqlite::Result<()> {
        stmt.raw_bind_parameter(idx, u64_to_sqlite_i64(*self))
    }
}

impl SqlCell for bool {
    const SQL_TYPE: SqlType = SqlType::Integer;
    const NOT_NULL: bool = true;

    fn bind(&self, stmt: &mut Statement<'_>, idx: usize) -> rusqlite::Result<()> {
        stmt.raw_bind_parameter(idx, i32::from(*self))
    }
}

impl SqlCell for f32 {
    const SQL_TYPE: SqlType = SqlType::Real;
    const NOT_NULL: bool = true;

    fn bind(&self, stmt: &mut Statement<'_>, idx: usize) -> rusqlite::Result<()> {
        stmt.raw_bind_parameter(idx, f64::from(*self))
    }
}

impl SqlCell for f64 {
    const SQL_TYPE: SqlType = SqlType::Real;
    const NOT_NULL: bool = true;

    fn bind(&self, stmt: &mut Statement<'_>, idx: usize) -> rusqlite::Result<()> {
        stmt.raw_bind_parameter(idx, *self)
    }
}

impl SqlCell for str {
    const SQL_TYPE: SqlType = SqlType::Text;
    const NOT_NULL: bool = true;

    fn bind(&self, stmt: &mut Statement<'_>, idx: usize) -> rusqlite::Result<()> {
        stmt.raw_bind_parameter(idx, self)
    }
}

impl SqlCell for String {
    const SQL_TYPE: SqlType = SqlType::Text;
    const NOT_NULL: bool = true;

    fn bind(&self, stmt: &mut Statement<'_>, idx: usize) -> rusqlite::Result<()> {
        stmt.raw_bind_parameter(idx, self.as_str())
    }
}

impl SqlCell for PersistentId {
    const SQL_TYPE: SqlType = SqlType::Text;
    const NOT_NULL: bool = true;

    fn bind(&self, stmt: &mut Statement<'_>, idx: usize) -> rusqlite::Result<()> {
        let buf = format_persistent_id_hex(*self);
        stmt.raw_bind_parameter(idx, persistent_id_as_str(&buf)?)
    }
}

impl SqlCell for Timestamp {
    const SQL_TYPE: SqlType = SqlType::Text;
    const NOT_NULL: bool = true;

    fn bind(&self, stmt: &mut Statement<'_>, idx: usize) -> rusqlite::Result<()> {
        stmt.raw_bind_parameter(idx, self.to_string())
    }
}

/// Defers `Display::to_string` until [`RowBinder`] actually binds a non-`None` cell.
struct DisplayCell<D>(D);

impl<D: fmt::Display> SqlCell for DisplayCell<D> {
    const SQL_TYPE: SqlType = SqlType::Text;
    const NOT_NULL: bool = true;

    fn bind(&self, stmt: &mut Statement<'_>, idx: usize) -> rusqlite::Result<()> {
        stmt.raw_bind_parameter(idx, self.0.to_string())
    }
}

/// Sink abstraction shared by [`SchemaCollector`] (DDL) and [`RowBinder`] (DML).
///
/// **Invariant:** [`SchemaCollector`] runs each `visit_*` function once on `Entity::default()`, so
/// visitors must emit an identical column sequence regardless of runtime field values — never wrap
/// `s.col(...)` calls in data-dependent `if` branches (use `Option<T>` or [`visit_opt`] instead).
trait ColumnSink {
    fn primary_key<T: SqlCell>(&mut self, name: &'static str, val: &T) -> Result<()>;
    fn col<T: SqlCell>(&mut self, name: &'static str, val: &T) -> Result<()>;
    fn col_raw<T: SqlCell>(&mut self, base_name: &'static str, val: &T) -> Result<()>;
    fn json<T: Serialize>(&mut self, name: &'static str, val: Option<&T>) -> Result<()>;

    fn enum_pair<R: SqlCell, D: fmt::Display>(
        &mut self,
        name: &'static str,
        raw: R,
        text: D,
    ) -> Result<()> {
        self.col_raw(name, &raw)?;
        self.col(name, &DisplayCell(text))
    }

    fn opt_enum_pair<R: SqlCell, D: fmt::Display>(
        &mut self,
        name: &'static str,
        val: Option<(R, D)>,
    ) -> Result<()> {
        let (raw, text) = match val {
            Some((r, t)) => (Some(r), Some(DisplayCell(t))),
            None => (None, None),
        };
        self.col_raw(name, &raw)?;
        self.col(name, &text)
    }
}

/// Adapts any [`ColumnSink`] so every visited field of an `Option<&T>` sub-struct becomes nullable
/// in DDL and binds `NULL` when `present` is `false`.
struct OptionalSink<'a, S> {
    inner: &'a mut S,
    present: bool,
}

impl<S: ColumnSink> ColumnSink for OptionalSink<'_, S> {
    fn primary_key<T: SqlCell>(&mut self, name: &'static str, val: &T) -> Result<()> {
        self.col(name, val)
    }

    fn col<T: SqlCell>(&mut self, name: &'static str, val: &T) -> Result<()> {
        let opt = self.present.then_some(val);
        self.inner.col(name, &opt)
    }

    fn col_raw<T: SqlCell>(&mut self, base_name: &'static str, val: &T) -> Result<()> {
        let opt = self.present.then_some(val);
        self.inner.col_raw(base_name, &opt)
    }

    fn json<T: Serialize>(&mut self, name: &'static str, val: Option<&T>) -> Result<()> {
        let opt = if self.present { val } else { None };
        self.inner.json(name, opt)
    }
}

fn visit_opt<'a, T: Default, S: ColumnSink>(
    val: Option<&T>,
    sink: &'a mut S,
    f: impl FnOnce(&T, &mut OptionalSink<'a, S>) -> Result<()>,
) -> Result<()> {
    let default;
    let (item, present) = if let Some(v) = val {
        (v, true)
    } else {
        default = T::default();
        (&default, false)
    };
    f(
        item,
        &mut OptionalSink {
            inner: sink,
            present,
        },
    )
}

struct ColumnDef {
    name: String,
    sql_type: SqlType,
    not_null: bool,
    primary_key: bool,
}

struct TableSchema {
    table: &'static str,
    columns: Vec<ColumnDef>,
}

impl TableSchema {
    fn column_count(&self) -> usize {
        self.columns.len()
    }

    fn create_table_sql(&self) -> String {
        let mut sql = format!("CREATE TABLE {} (\n", self.table);
        for (i, col) in self.columns.iter().enumerate() {
            if i > 0 {
                sql.push_str(",\n");
            }
            let _ = write!(sql, "    {} {}", col.name, col.sql_type.as_sql());
            if col.primary_key {
                sql.push_str(" PRIMARY KEY");
            }
            if col.not_null {
                sql.push_str(" NOT NULL");
            }
        }
        sql.push_str("\n)");
        sql
    }

    fn insert_sql(&self) -> String {
        let mut sql = format!("INSERT INTO {} (", self.table);
        for (i, col) in self.columns.iter().enumerate() {
            if i > 0 {
                sql.push_str(", ");
            }
            sql.push_str(&col.name);
        }
        sql.push_str(") VALUES (");
        for i in 1..=self.columns.len() {
            if i > 1 {
                sql.push_str(", ");
            }
            let _ = write!(sql, "?{i}");
        }
        sql.push(')');
        sql
    }
}

struct SchemaCollector {
    table: &'static str,
    columns: Vec<ColumnDef>,
    seen: HashSet<String>,
    has_primary_key: bool,
}

impl SchemaCollector {
    fn new(table: &'static str) -> Self {
        Self {
            table,
            columns: Vec::new(),
            seen: HashSet::new(),
            has_primary_key: false,
        }
    }

    fn collect<T: Default>(
        table: &'static str,
        visit: impl FnOnce(&T, &mut Self) -> Result<()>,
    ) -> Result<TableSchema> {
        let mut collector = Self::new(table);
        visit(&T::default(), &mut collector)?;
        Ok(TableSchema {
            table,
            columns: collector.columns,
        })
    }

    fn push_col(
        &mut self,
        name: String,
        sql_type: SqlType,
        not_null: bool,
        primary_key: bool,
    ) -> Result<()> {
        if primary_key && self.has_primary_key {
            return Err(MusicDbError::Sqlite(rusqlite::Error::InvalidColumnName(
                format!("duplicate primary key `{name}` in table `{}`", self.table),
            )));
        }
        if !self.seen.insert(name.clone()) {
            return Err(MusicDbError::Sqlite(rusqlite::Error::InvalidColumnName(
                format!("duplicate column `{name}` in table `{}`", self.table),
            )));
        }
        if primary_key {
            self.has_primary_key = true;
        }
        self.columns.push(ColumnDef {
            name,
            sql_type,
            not_null,
            primary_key,
        });
        Ok(())
    }
}

impl ColumnSink for SchemaCollector {
    fn primary_key<T: SqlCell>(&mut self, name: &'static str, _val: &T) -> Result<()> {
        self.push_col(name.to_owned(), T::SQL_TYPE, T::NOT_NULL, true)
    }

    fn col<T: SqlCell>(&mut self, name: &'static str, _val: &T) -> Result<()> {
        self.push_col(name.to_owned(), T::SQL_TYPE, T::NOT_NULL, false)
    }

    fn col_raw<T: SqlCell>(&mut self, base_name: &'static str, _val: &T) -> Result<()> {
        self.push_col(format!("{base_name}_raw"), T::SQL_TYPE, T::NOT_NULL, false)
    }

    fn json<T: Serialize>(&mut self, name: &'static str, _val: Option<&T>) -> Result<()> {
        self.push_col(name.to_owned(), SqlType::Text, false, false)
    }
}

struct RowBinder<'tx> {
    stmt: Statement<'tx>,
    next_idx: usize,
}

impl<'tx> RowBinder<'tx> {
    fn prepare(tx: &'tx Transaction<'_>, sql: &str) -> Result<Self> {
        Ok(Self {
            stmt: tx.prepare(sql)?,
            next_idx: 1,
        })
    }

    fn bind_cell<T: SqlCell>(&mut self, val: &T) -> Result<()> {
        val.bind(&mut self.stmt, self.next_idx)?;
        self.next_idx = self.next_idx.saturating_add(1);
        Ok(())
    }

    fn execute_row(&mut self, expected_cols: usize) -> Result<()> {
        let bound = self.next_idx.saturating_sub(1);
        self.next_idx = 1;
        if bound != expected_cols {
            return Err(MusicDbError::Sqlite(
                rusqlite::Error::InvalidParameterCount(bound, expected_cols),
            ));
        }
        self.stmt.raw_execute()?;
        Ok(())
    }
}

impl ColumnSink for RowBinder<'_> {
    fn primary_key<T: SqlCell>(&mut self, _name: &'static str, val: &T) -> Result<()> {
        self.bind_cell(val)
    }

    fn col<T: SqlCell>(&mut self, _name: &'static str, val: &T) -> Result<()> {
        self.bind_cell(val)
    }

    fn col_raw<T: SqlCell>(&mut self, _base_name: &'static str, val: &T) -> Result<()> {
        self.bind_cell(val)
    }

    fn json<T: Serialize>(&mut self, _name: &'static str, val: Option<&T>) -> Result<()> {
        let serialized = val.map(serde_json::to_string).transpose()?;
        self.bind_cell(&serialized)
    }
}

struct EntitySchemas {
    library_metadata: TableSchema,
    albums: TableSchema,
    artists: TableSchema,
    tracks: TableSchema,
    playlists: TableSchema,
    social_profiles: TableSchema,
    pending_cloud_deletions: TableSchema,
}

impl EntitySchemas {
    fn build() -> Result<Self> {
        Ok(Self {
            library_metadata: SchemaCollector::collect("library_metadata", visit_library_metadata)?,
            albums: SchemaCollector::collect("albums", visit_album)?,
            artists: SchemaCollector::collect("artists", visit_artist)?,
            tracks: SchemaCollector::collect("tracks", visit_track)?,
            playlists: SchemaCollector::collect("playlists", visit_playlist)?,
            social_profiles: SchemaCollector::collect("social_profiles", visit_social_profile)?,
            pending_cloud_deletions: SchemaCollector::collect(
                "pending_cloud_deletions",
                visit_pending_cloud_deletion,
            )?,
        })
    }

    fn all(&self) -> [&TableSchema; 7] {
        [
            &self.library_metadata,
            &self.albums,
            &self.artists,
            &self.tracks,
            &self.playlists,
            &self.social_profiles,
            &self.pending_cloud_deletions,
        ]
    }
}

// ---------------------------------------------------------------------------
// Exhaustive single-source entity and sub-struct visitors
// ---------------------------------------------------------------------------

#[expect(
    clippy::too_many_lines,
    reason = "exhaustive LibraryMetadata column projection"
)]
fn visit_library_metadata<S: ColumnSink>(m: &LibraryMetadata, s: &mut S) -> Result<()> {
    let LibraryMetadata {
        persistent_id,
        itunes_persistent_id,
        revision_hash,
        file_size,
        app_version,
        format_major_version,
        format_minor_version,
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

    s.primary_key("persistent_id", persistent_id)?;
    s.col("itunes_persistent_id", itunes_persistent_id)?;
    s.col("revision_hash", revision_hash)?;
    s.col("file_size", file_size)?;
    s.col("app_version", app_version)?;
    s.col("format_major_version", format_major_version)?;
    s.col("format_minor_version", format_minor_version)?;
    s.col("hsma_count", hsma_count)?;
    s.col("declared_track_count", declared_track_count)?;
    s.col("declared_album_count", declared_album_count)?;
    s.col("declared_artist_count", declared_artist_count)?;
    s.col("declared_playlist_count", declared_playlist_count)?;
    s.col("timezone_offset_seconds", timezone_offset_seconds)?;
    s.col("active_account_id", active_account_id)?;
    s.col("cloud_library_account_id", cloud_library_account_id)?;
    s.col("store_account_id", store_account_id)?;
    s.col("date_modified_utc", date_modified)?;
    s.opt_enum_pair(
        "cloud_library_state",
        cloud_library_state.map(|state| (state.raw(), state)),
    )?;
    s.col("date_cloud_synced_utc", date_cloud_synced)?;
    s.col("cloud_database_revision", cloud_database_revision)?;
    s.col(
        "date_cloud_purchase_history_modified_utc",
        date_cloud_purchase_history_modified,
    )?;
    s.col("date_account_lease_expires_utc", date_account_lease_expires)?;
    s.col(
        "date_cloud_library_lease_expires_utc",
        date_cloud_library_lease_expires,
    )?;
    s.col("cloud_sync_schema_version", cloud_sync_schema_version)?;
    s.col("local_schema_version", local_schema_version)?;
    s.col("cloud_library_id", cloud_library_id)?;
    s.col("cloud_sync_session_id", cloud_sync_session_id)?;
    s.col("show_song_list_checkboxes", show_song_list_checkboxes)?;
    s.col("keep_media_folder_organized", keep_media_folder_organized)?;
    s.col("copy_files_to_media_folder", copy_files_to_media_folder)?;
    s.col("media_folder_uri", media_folder_uri)?;
    s.col("media_folder_path", media_folder_path)?;
    s.col("imported_itl_path", imported_itl_path)?;
    s.json(
        "songs_view_preferences_json",
        songs_view_preferences.as_ref(),
    )?;
    Ok(())
}

fn visit_album<S: ColumnSink>(a: &Album, s: &mut S) -> Result<()> {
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

    s.primary_key("persistent_id", persistent_id)?;
    s.col("itunes_persistent_id", itunes_persistent_id)?;
    s.col("first_track_persistent_id", first_track_persistent_id)?;
    s.col("title", title)?;
    s.col("artist", artist)?;
    s.col("album_artist", album_artist)?;
    s.col("cloud_album_id", cloud_album_id)?;
    s.col("editorial_notes", editorial_notes)?;
    s.col("catalog_genre", catalog_genre)?;
    s.col("motion_artwork_url", motion_artwork_url)?;
    s.col("motion_preview_frame_url", motion_preview_frame_url)?;
    s.col("motion_artwork_token", motion_artwork_token)?;
    s.col("is_compilation", is_compilation)?;
    s.col("playlist_only", playlist_only)?;
    s.enum_pair(
        "catalog_album_type",
        catalog_album_type.raw(),
        *catalog_album_type,
    )?;
    s.col("star_rating", star_rating)?;
    s.col("stars", &stars)?;
    s.col("star_rating_is_computed", star_rating_is_computed)?;
    // `suggestion_flag_raw` stores `SuggestionFlag::raw()` (canonical base code 0..=3 or Unknown(v));
    // the 0x0100 wire bit is exported in `suggestion_locally_modified`.
    s.enum_pair("suggestion_flag", suggestion_flag.raw(), *suggestion_flag)?;
    s.col("suggestion_locally_modified", suggestion_locally_modified)?;
    s.col(
        "date_suggestion_flag_modified_utc",
        date_suggestion_flag_modified,
    )?;
    s.col("date_last_played_utc", date_last_played)?;
    s.col("date_cloud_synced_utc", date_cloud_synced)?;
    s.col("date_released_utc", date_released)?;
    s.col("apple_music_store_album_id", apple_music_store_album_id)?;
    Ok(())
}

fn visit_artist<S: ColumnSink>(a: &Artist, s: &mut S) -> Result<()> {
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

    s.primary_key("persistent_id", persistent_id)?;
    s.col("itunes_persistent_id", itunes_persistent_id)?;
    s.col("name", name)?;
    s.col("sort_name", sort_name)?;
    s.col("cloud_artist_id", cloud_artist_id)?;
    s.col("playlist_only", playlist_only)?;
    s.enum_pair("suggestion_flag", suggestion_flag.raw(), *suggestion_flag)?;
    s.col("suggestion_locally_modified", suggestion_locally_modified)?;
    s.col(
        "date_suggestion_flag_modified_utc",
        date_suggestion_flag_modified,
    )?;
    s.col("date_cloud_synced_utc", date_cloud_synced)?;
    s.col("apple_music_store_artist_id", apple_music_store_artist_id)?;
    s.col("artwork_uuid", artwork_uuid)?;
    visit_opt(artwork_cache.as_ref(), s, visit_artwork_cache)?;
    s.col("artwork_url", artwork_url)?;
    Ok(())
}

fn visit_artwork_cache<S: ColumnSink>(ac: &ArtworkCacheInfo, s: &mut S) -> Result<()> {
    let ArtworkCacheInfo {
        source_kind,
        cache_state,
        size_kind,
        image_format,
    } = ac;

    s.col("artwork_source_kind", source_kind)?;
    s.col("artwork_cache_state", cache_state)?;
    s.col("artwork_size_kind", size_kind)?;
    s.enum_pair("artwork_image_format", image_format.raw(), *image_format)?;
    Ok(())
}

fn visit_track_gapless<S: ColumnSink>(g: &TrackGaplessInfo, s: &mut S) -> Result<()> {
    let TrackGaplessInfo {
        encoder_delay,
        encoder_padding,
        flags,
        total_samples,
        last_eight_frames_offset,
    } = g;

    s.col("gapless_encoder_delay", encoder_delay)?;
    s.col("gapless_encoder_padding", encoder_padding)?;
    s.col("gapless_playback_flags", flags)?;
    s.col("gapless_total_samples", total_samples)?;
    s.col("gapless_last_eight_frames_offset", last_eight_frames_offset)?;
    Ok(())
}

fn visit_track_drm<S: ColumnSink>(d: &TrackDrmInfo, s: &mut S) -> Result<()> {
    let TrackDrmInfo {
        account_id,
        platform,
        version_restrictions,
    } = d;

    s.col("drm_account_id", account_id)?;
    s.col("drm_platform", platform)?;
    s.col("drm_version_restrictions", version_restrictions)?;
    Ok(())
}

fn visit_sort_modes<S: ColumnSink>(m: &TrackSortModes, s: &mut S) -> Result<()> {
    let TrackSortModes {
        title,
        album,
        artist,
        album_artist,
        composer,
        show,
    } = m;

    s.col("sort_title_mode", &DisplayCell(*title))?;
    s.col("sort_album_mode", &DisplayCell(*album))?;
    s.col("sort_artist_mode", &DisplayCell(*artist))?;
    s.col("sort_album_artist_mode", &DisplayCell(*album_artist))?;
    s.col("sort_composer_mode", &DisplayCell(*composer))?;
    s.col("sort_show_mode", &DisplayCell(*show))?;
    Ok(())
}

fn visit_video_info<S: ColumnSink>(v: &TrackVideoInfo, s: &mut S) -> Result<()> {
    let TrackVideoInfo {
        width,
        height,
        codec_fourcc,
        video_bit_rate_kbps,
        avc_profile_idc,
        avc_level_idc,
        frame_rate_milli,
        color_bit_depth,
    } = v;

    s.col("video_width", width)?;
    s.col("video_height", height)?;
    s.col("video_codec_fourcc", codec_fourcc)?;
    s.col("video_bit_rate_kbps", video_bit_rate_kbps)?;
    s.col("video_avc_profile_idc", avc_profile_idc)?;
    s.col("video_avc_level_idc", avc_level_idc)?;
    s.col("video_frame_rate_milli", frame_rate_milli)?;
    s.col("video_color_bit_depth", color_bit_depth)?;
    Ok(())
}

fn visit_equalizer_preset<S: ColumnSink>(eq: &EqualizerPreset, s: &mut S) -> Result<()> {
    let EqualizerPreset {
        raw,
        preset_id,
        name,
    } = eq;

    s.col("equalizer_raw", raw)?;
    s.col("equalizer_preset_id", preset_id)?;
    s.col("equalizer_name", name)?;
    Ok(())
}

#[expect(
    clippy::too_many_lines,
    reason = "single-source exhaustive 154-column SQLite projection for Track"
)]
fn visit_track<S: ColumnSink>(t: &Track, s: &mut S) -> Result<()> {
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
        has_local_custom_lyrics,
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

    s.primary_key("persistent_id", persistent_id)?;
    s.col("title", title)?;
    s.col("album", album)?;
    s.col("artist", artist)?;
    s.col("album_artist", album_artist)?;
    s.col("composer", composer)?;
    s.col("genre", genre)?;
    s.col("store_genre_id", store_genre_id)?;
    s.col("kind", kind)?;
    s.col("comments", comments)?;
    s.col("grouping", grouping)?;
    s.col("work_name", work_name)?;
    s.col("movement_name", movement_name)?;
    s.col("movement_number", movement_number)?;
    s.col("movement_total", movement_total)?;
    s.col("sort_title", sort_title)?;
    s.col("sort_album", sort_album)?;
    s.col("sort_artist", sort_artist)?;
    s.col("sort_album_artist", sort_album_artist)?;
    s.col("sort_composer", sort_composer)?;
    s.col("sort_show", sort_show)?;
    visit_sort_modes(sort_modes, s)?;
    s.col("track_number", track_number)?;
    s.col("track_total", track_total)?;
    s.col("disc_number", disc_number)?;
    s.col("disc_total", disc_total)?;
    s.col("year", year)?;
    s.col("bpm", bpm)?;
    s.col("duration_ms", duration_ms)?;
    s.col("file_size", file_size)?;
    s.col("bit_rate", bit_rate)?;
    s.col("is_vbr", is_vbr)?;
    s.col("sample_rate", sample_rate)?;
    s.col("audio_channel_count", audio_channel_count)?;
    s.col("file_type_fourcc", file_type_fourcc)?;
    s.col("codec_fourcc", codec_fourcc)?;
    visit_opt(video_info.as_ref(), s, visit_video_info)?;
    s.col("volume_adjustment", volume_adjustment)?;
    s.col("normalization", normalization)?;
    visit_opt(gapless.as_ref(), s, visit_track_gapless)?;
    visit_opt(equalizer_preset.as_ref(), s, visit_equalizer_preset)?;
    s.col("star_rating", star_rating)?;
    s.col("stars", &stars)?;
    s.enum_pair("suggestion_flag", suggestion_flag.raw(), *suggestion_flag)?;
    s.col("suggestion_locally_modified", suggestion_locally_modified)?;
    s.col(
        "date_suggestion_flag_modified_utc",
        date_suggestion_flag_modified,
    )?;
    s.col("disabled", disabled)?;
    s.col("skip_when_shuffling", skip_when_shuffling)?;
    s.col("has_been_played", has_been_played)?;
    s.col("remember_playback_position", remember_playback_position)?;
    s.col("show_composer_in_all_views", show_composer_in_all_views)?;
    s.col("use_work_and_movement", use_work_and_movement)?;
    s.col("album_is_compilation", album_is_compilation)?;
    s.col("part_of_gapless_album", part_of_gapless_album)?;
    s.col("playlist_only", playlist_only)?;
    s.col("purchased", purchased)?;
    s.col("has_custom_lyrics", has_custom_lyrics)?;
    s.col("has_local_custom_lyrics", has_local_custom_lyrics)?;
    s.col("has_pending_cloud_lyrics", has_pending_cloud_lyrics)?;
    s.col("has_unsynced_local_changes", has_unsynced_local_changes)?;
    s.col("custom_lyrics_hash", custom_lyrics_hash)?;
    s.col("has_catalog_synced_lyrics", has_catalog_synced_lyrics)?;
    s.col("is_itunes_matched", is_itunes_matched)?;
    s.col("is_apple_music_catalog", is_apple_music_catalog)?;
    s.col("is_apple_digital_master", is_apple_digital_master)?;
    s.col("is_cloud_unavailable", is_cloud_unavailable)?;
    s.col("is_available_in_catalog", is_available_in_catalog)?;
    s.enum_pair("audio_traits", audio_traits.bits(), *audio_traits)?;
    s.enum_pair(
        "downloaded_audio_traits",
        downloaded_audio_traits.bits(),
        *downloaded_audio_traits,
    )?;
    s.col("purchaser_account_id", purchaser_account_id)?;
    visit_opt(drm.as_ref(), s, visit_track_drm)?;
    s.col("cloud_saga_id", cloud_saga_id)?;
    s.col("store_track_adam_id", store_track_adam_id)?;
    s.col("apple_music_store_album_id", apple_music_store_album_id)?;
    s.col("apple_music_store_artist_id", apple_music_store_artist_id)?;
    s.col(
        "apple_music_store_album_artist_id",
        apple_music_store_album_artist_id,
    )?;
    s.col("storefront_id", storefront_id)?;
    s.col("purchaser_email", purchaser_email)?;
    s.col("purchaser_name", purchaser_name)?;
    s.enum_pair(
        "downloaded_state",
        downloaded_state.raw(),
        *downloaded_state,
    )?;
    s.enum_pair("cloud_status", cloud_status.raw(), *cloud_status)?;
    s.col("cloud_album_id", cloud_album_id)?;
    s.col("cloud_artist_id", cloud_artist_id)?;
    s.col("cloud_artwork_url", cloud_artwork_url)?;
    s.col("cloud_artwork_token", cloud_artwork_token)?;
    s.col("cloud_artwork_color_values", cloud_artwork_color_values)?;
    s.col("cloud_lyrics", cloud_lyrics)?;
    s.col("cloud_lyrics_token", cloud_lyrics_token)?;
    s.col(
        "universal_playback_position_key",
        universal_playback_position_key,
    )?;
    s.col("cloud_universal_library_id", cloud_universal_library_id)?;
    s.col("redownload_params", redownload_params)?;
    s.enum_pair(
        "content_advisory",
        content_advisory.raw(),
        *content_advisory,
    )?;
    s.enum_pair("media_type", media_type.raw(), *media_type)?;
    s.col("playback_start_ms", playback_start_ms)?;
    s.col("playback_stop_ms", playback_stop_ms)?;
    s.col("playback_bookmark_ms", playback_bookmark_ms)?;
    s.col("play_count", play_count)?;
    s.col("true_play_count", true_play_count)?;
    s.col("skip_count", skip_count)?;
    s.col("true_skip_count", true_skip_count)?;
    s.col("date_added_utc", date_added)?;
    s.col("date_modified_utc", date_modified)?;
    s.col("date_last_played_utc", date_last_played)?;
    s.col(
        "date_has_been_played_modified_utc",
        date_has_been_played_modified,
    )?;
    s.col("date_last_skipped_utc", date_last_skipped)?;
    s.col("date_released_utc", date_released)?;
    s.col("date_purchased_utc", date_purchased)?;
    s.col("date_cloud_synced_utc", date_cloud_synced)?;
    s.col("file_url", file_url)?;
    s.col("legacy_file_path", legacy_file_path)?;
    s.col("book_path", book_path)?;
    s.col("album_persistent_id", album_persistent_id)?;
    s.col("artist_persistent_id", artist_persistent_id)?;
    s.col("artwork_uuid", artwork_uuid)?;
    visit_opt(artwork_cache.as_ref(), s, visit_artwork_cache)?;
    s.col("artwork_count", artwork_count)?;
    s.opt_enum_pair("embedded_artwork", embedded_artwork.map(|k| (k.raw(), k)))?;
    s.col("artwork_total_size_bytes", artwork_total_size_bytes)?;
    s.col("file_folder_count", file_folder_count)?;
    s.col("library_folder_count", library_folder_count)?;
    s.col("isrc", isrc)?;
    s.col("copyright", copyright)?;
    s.json(
        "extra_strings_json",
        (!extra_strings.is_empty()).then_some(extra_strings),
    )?;
    Ok(())
}

fn visit_smart_playlist_limit<S: ColumnSink>(limit: &SmartPlaylistLimit, s: &mut S) -> Result<()> {
    let SmartPlaylistLimit {
        count,
        unit,
        selection,
    } = limit;

    s.col("smart_limit_count", count)?;
    s.enum_pair("smart_limit_unit", unit.raw(), *unit)?;
    // `SmartSelectionMethod` is a non-injective 2-byte `(method, negate)` pair (like `SortMode`),
    // so it intentionally stays TEXT-only.
    s.col("smart_limit_selection", &DisplayCell(*selection))?;
    Ok(())
}

fn visit_smart_playlist_config<S: ColumnSink>(sp: &SmartPlaylistConfig, s: &mut S) -> Result<()> {
    let SmartPlaylistConfig {
        live_updating,
        match_rules,
        match_only_checked_items,
        is_genius,
        limit,
        rule_group,
    } = sp;

    s.col("smart_live_updating", live_updating)?;
    s.col("smart_match_rules", match_rules)?;
    s.col("smart_match_only_checked_items", match_only_checked_items)?;
    s.col("smart_is_genius", is_genius)?;
    visit_opt(limit.as_ref(), s, visit_smart_playlist_limit)?;
    let conjunction = rule_group.as_ref().map(|g| DisplayCell(g.conjunction));
    s.col("smart_conjunction", &conjunction)?;
    s.json("smart_playlist_json", Some(sp))?;
    Ok(())
}

fn visit_playlist_view_preferences<S: ColumnSink>(
    vp: &PlaylistViewPreferences,
    s: &mut S,
) -> Result<()> {
    let PlaylistViewPreferences {
        view_as,
        sort_field,
        sort_ascending,
        visible_columns,
    } = vp;
    // `visible_columns` is preserved inside `view_preferences_json`.
    let _ = visible_columns;

    s.col("view_as", view_as)?;
    s.col("sort_field", sort_field)?;
    s.col("sort_ascending", sort_ascending)?;
    s.json("view_preferences_json", Some(vp))?;
    Ok(())
}

#[expect(
    clippy::too_many_lines,
    reason = "single-source exhaustive 61-column SQLite projection for Playlist"
)]
fn visit_playlist<S: ColumnSink>(p: &Playlist, s: &mut S) -> Result<()> {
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
    // Normalized into `playlist_items` child table.
    let _ = track_persistent_ids;
    // Inverse hierarchy derived from `playlists.parent_persistent_id`.
    let _ = child_playlist_persistent_ids;

    s.primary_key("persistent_id", persistent_id)?;
    s.col("parent_persistent_id", parent_persistent_id)?;
    s.col("name", name)?;
    s.col("description", description)?;
    s.col("kind", &DisplayCell(*kind))?;
    s.col("is_master", is_master)?;
    s.col("is_folder", is_folder)?;
    s.col("is_smart", is_smart)?;
    s.col("is_subscribed", is_subscribed)?;
    s.col("show_in_profile_and_search", show_in_profile_and_search)?;
    s.enum_pair("system_kind", system_kind.raw(), *system_kind)?;
    s.enum_pair("suggestion_flag", suggestion_flag.raw(), *suggestion_flag)?;
    s.col("suggestion_locally_modified", suggestion_locally_modified)?;
    s.col(
        "date_suggestion_flag_modified_utc",
        date_suggestion_flag_modified,
    )?;
    s.col("date_created_utc", date_created)?;
    s.col("date_modified_utc", date_modified)?;
    s.col("date_last_played_utc", date_last_played)?;
    s.col("date_cloud_published_utc", date_cloud_published)?;
    s.col("date_added_utc", date_added)?;
    s.col("play_count", play_count)?;
    s.col("true_play_count", true_play_count)?;
    s.col("refresh_interval_seconds", refresh_interval_seconds)?;
    s.enum_pair("share_mode", share_mode.raw(), *share_mode)?;
    s.col("cloud_saga_id", cloud_saga_id)?;
    s.col("universal_library_id", universal_library_id)?;
    s.col("cloud_uuid", cloud_uuid)?;
    s.col("subscribed_container_url", subscribed_container_url)?;
    s.col("owner_name", owner_name)?;
    s.col("owner_id", owner_id)?;
    s.col(
        "author_social_profile_persistent_id",
        author_social_profile_persistent_id,
    )?;
    s.col("cloud_artwork_url", cloud_artwork_url)?;
    s.col("cloud_artwork_token", cloud_artwork_token)?;
    s.col("version_hash", version_hash)?;
    s.col("motion_artwork_url", motion_artwork_url)?;
    s.col("motion_preview_frame_url", motion_preview_frame_url)?;
    s.col("motion_artwork_token", motion_artwork_token)?;
    s.col("cover_artwork_recipe", cover_artwork_recipe)?;
    s.col("group_sort_key", group_sort_key)?;
    s.col("artwork_uuid", artwork_uuid)?;
    visit_opt(artwork_cache.as_ref(), s, visit_artwork_cache)?;
    s.col("declared_track_count", declared_track_count)?;
    visit_opt(smart_playlist.as_ref(), s, visit_smart_playlist_config)?;
    visit_opt(
        view_preferences.as_ref(),
        s,
        visit_playlist_view_preferences,
    )?;
    Ok(())
}

fn visit_social_profile<S: ColumnSink>(sp: &SocialProfile, s: &mut S) -> Result<()> {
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

    s.primary_key("persistent_id", persistent_id)?;
    s.col("profile_id", profile_id)?;
    s.col("name", name)?;
    s.col("handle", handle)?;
    s.col("avatar_id", avatar_id)?;
    s.col("avatar_url", avatar_url)?;
    s.col("artwork_uuid", artwork_uuid)?;
    visit_opt(artwork_cache.as_ref(), s, visit_artwork_cache)?;
    Ok(())
}

fn visit_pending_cloud_deletion<S: ColumnSink>(d: &PendingCloudDeletion, s: &mut S) -> Result<()> {
    let PendingCloudDeletion {
        cloud_saga_id,
        kind,
    } = d;

    s.col("cloud_saga_id", cloud_saga_id)?;
    s.enum_pair("deletion_kind", kind.raw(), *kind)?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Public Library::export_sqlite entry point & DDL/DML orchestration
// ---------------------------------------------------------------------------

impl Library {
    /// Exports the entire [`Library`] domain model into a normalized, indexed SQLite database file at `path`.
    ///
    /// Sets `PRAGMA user_version = 2` ([`SQLITE_SCHEMA_VERSION`]). Wire-backed enums are exported as
    /// `<name>_raw INTEGER` followed by `<name> TEXT` (for `suggestion_flag_raw`, the integer stores
    /// [`crate::SuggestionFlag::raw`] — the canonical base code `0..=3` or `Unknown(v)` — while
    /// `suggestion_locally_modified` holds the `0x0100` wire bit). Smart playlist rule trees are
    /// normalized across `smart_playlist_rule_groups` and `smart_playlist_rules`.
    ///
    /// Writes to a temporary file in the destination directory first and atomically renames it to `path`
    /// on completion so an existing file is never left half-written on failure.
    ///
    /// # Errors
    /// Returns [`MusicDbError`] if creating, populating, or renaming the SQLite database fails.
    pub fn export_sqlite(&self, path: impl AsRef<Path>) -> Result<()> {
        let final_path = path.as_ref();
        let temp_path = temp_sibling_sqlite_path(final_path);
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
        let schemas = EntitySchemas::build()?;
        let mut conn = Connection::open(path)?;
        create_tables(&conn, &schemas)?;

        let tx = conn.transaction()?;
        insert_entities(
            &tx,
            &schemas.library_metadata,
            std::slice::from_ref(&self.metadata),
            visit_library_metadata,
        )?;
        insert_entities(&tx, &schemas.albums, &self.albums, visit_album)?;
        insert_entities(&tx, &schemas.artists, &self.artists, visit_artist)?;
        insert_entities(&tx, &schemas.tracks, &self.tracks, visit_track)?;
        insert_playlists(&tx, &schemas.playlists, &self.playlists)?;
        insert_entities(
            &tx,
            &schemas.social_profiles,
            &self.social_profiles,
            visit_social_profile,
        )?;
        insert_entities(
            &tx,
            &schemas.pending_cloud_deletions,
            &self.pending_cloud_deletions,
            visit_pending_cloud_deletion,
        )?;
        tx.commit()?;

        create_indexes_and_views(&conn)?;
        conn.close().map_err(|(_, err)| MusicDbError::Sqlite(err))?;
        Ok(())
    }
}

fn create_tables(conn: &Connection, schemas: &EntitySchemas) -> Result<()> {
    conn.execute_batch(&format!(
        "
        PRAGMA synchronous = OFF;
        PRAGMA journal_mode = MEMORY;
        PRAGMA foreign_keys = OFF;
        PRAGMA user_version = {SQLITE_SCHEMA_VERSION};
        "
    ))?;

    for schema in schemas.all() {
        conn.execute(&schema.create_table_sql(), [])?;
    }

    conn.execute_batch(
        "\
CREATE TABLE playlist_items (
    playlist_persistent_id TEXT NOT NULL,
    position INTEGER NOT NULL,
    track_persistent_id TEXT NOT NULL,
    PRIMARY KEY (playlist_persistent_id, position)
);

CREATE TABLE smart_playlist_rule_groups (
    playlist_persistent_id TEXT NOT NULL,
    group_id INTEGER NOT NULL,
    parent_group_id INTEGER,
    position INTEGER NOT NULL,
    depth INTEGER NOT NULL,
    conjunction TEXT NOT NULL,
    negated INTEGER NOT NULL,
    PRIMARY KEY (playlist_persistent_id, group_id)
);

CREATE TABLE smart_playlist_rules (
    playlist_persistent_id TEXT NOT NULL,
    rule_index INTEGER NOT NULL,
    group_id INTEGER NOT NULL,
    position INTEGER NOT NULL,
    field_raw INTEGER NOT NULL,
    field TEXT NOT NULL,
    operator_raw INTEGER NOT NULL,
    operator TEXT NOT NULL,
    description TEXT NOT NULL,
    value_json TEXT NOT NULL,
    PRIMARY KEY (playlist_persistent_id, rule_index)
);",
    )?;
    Ok(())
}

fn insert_entities<'tx, T>(
    tx: &'tx Transaction<'_>,
    schema: &TableSchema,
    items: &[T],
    visit: impl Fn(&T, &mut RowBinder<'tx>) -> Result<()>,
) -> Result<()> {
    let sql = schema.insert_sql();
    let mut binder = RowBinder::prepare(tx, &sql)?;
    let expected = schema.column_count();
    for item in items {
        visit(item, &mut binder)?;
        binder.execute_row(expected)?;
    }
    Ok(())
}

fn insert_playlists(
    tx: &Transaction<'_>,
    playlist_schema: &TableSchema,
    playlists: &[Playlist],
) -> Result<()> {
    let pl_sql = playlist_schema.insert_sql();
    let mut pl_binder = RowBinder::prepare(tx, &pl_sql)?;
    let expected = playlist_schema.column_count();
    let mut item_stmt = tx.prepare(
        "INSERT INTO playlist_items (
            playlist_persistent_id, position, track_persistent_id
        ) VALUES (?1, ?2, ?3)",
    )?;
    let mut group_stmt = tx.prepare(
        "INSERT INTO smart_playlist_rule_groups (
            playlist_persistent_id, group_id, parent_group_id, position, depth,
            conjunction, negated
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
    )?;
    let mut rule_stmt = tx.prepare(
        "INSERT INTO smart_playlist_rules (
            playlist_persistent_id, rule_index, group_id, position, field_raw,
            field, operator_raw, operator, description, value_json
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
    )?;

    for p in playlists {
        visit_playlist(p, &mut pl_binder)?;
        pl_binder.execute_row(expected)?;

        let p_pid_buf = format_persistent_id_hex(p.persistent_id);
        let p_pid = persistent_id_as_str(&p_pid_buf)?;
        for (pos, tpid) in p.track_persistent_ids.iter().enumerate() {
            let pos_i64 = i64::try_from(pos).unwrap_or(i64::MAX);
            let t_pid_buf = format_persistent_id_hex(*tpid);
            let t_pid = persistent_id_as_str(&t_pid_buf)?;
            item_stmt.execute(params![p_pid, pos_i64, t_pid])?;
        }

        if let Some(smart) = &p.smart_playlist
            && let Some(group) = &smart.rule_group
        {
            let mut inserter = SmartRuleInserter {
                group_stmt: &mut group_stmt,
                rule_stmt: &mut rule_stmt,
                playlist_pid: p_pid,
                rule_index: 0,
                next_group_id: 1,
            };
            inserter.insert_group(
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
    Ok(())
}

#[derive(Clone, Copy)]
struct GroupPlacement {
    group_id: i64,
    parent_group_id: Option<i64>,
    position: i64,
    depth: i64,
}

struct SmartRuleInserter<'a, 'tx> {
    group_stmt: &'a mut Statement<'tx>,
    rule_stmt: &'a mut Statement<'tx>,
    playlist_pid: &'a str,
    rule_index: i64,
    next_group_id: i64,
}

impl SmartRuleInserter<'_, '_> {
    fn insert_group(&mut self, group: &SmartRuleGroup, placement: GroupPlacement) -> Result<()> {
        let SmartRuleGroup {
            conjunction,
            negated,
            rules,
        } = group;
        self.group_stmt.execute(params![
            self.playlist_pid,
            placement.group_id,
            placement.parent_group_id,
            placement.position,
            placement.depth,
            conjunction.to_string(),
            i32::from(*negated),
        ])?;

        for (pos, node) in rules.iter().enumerate() {
            let pos_i64 = i64::try_from(pos).unwrap_or(i64::MAX);
            match node {
                SmartRuleNode::Group(sub) => {
                    let child_group_id = self.next_group_id;
                    self.next_group_id = self.next_group_id.saturating_add(1);
                    self.insert_group(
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
                        field_id,
                        field,
                        operator,
                        comparison_raw,
                        value,
                        description,
                    } = cond;
                    let val_json = serde_json::to_string(value)?;
                    self.rule_stmt.execute(params![
                        self.playlist_pid,
                        self.rule_index,
                        placement.group_id,
                        pos_i64,
                        field_id,
                        field.to_string(),
                        comparison_raw,
                        operator.to_string(),
                        description,
                        val_json,
                    ])?;
                    self.rule_index = self.rule_index.saturating_add(1);
                }
            }
        }
        Ok(())
    }
}

fn create_indexes_and_views(conn: &Connection) -> Result<()> {
    let hidden_cloud_kind = DistinguishedPlaylistKind::HiddenCloudPlaylistOnlyTracks.raw();
    conn.execute_batch(&format!(
        "\
CREATE INDEX idx_tracks_album_pid ON tracks(album_persistent_id);
CREATE INDEX idx_tracks_artist_pid ON tracks(artist_persistent_id);
CREATE INDEX idx_tracks_title ON tracks(title);
CREATE INDEX idx_tracks_artist ON tracks(artist);
CREATE INDEX idx_tracks_album ON tracks(album);
CREATE INDEX idx_tracks_cloud_status ON tracks(cloud_status);
CREATE INDEX idx_tracks_suggestion ON tracks(suggestion_flag);
CREATE INDEX idx_tracks_unsynced ON tracks(has_unsynced_local_changes);
CREATE INDEX idx_albums_artist ON albums(artist);
CREATE INDEX idx_albums_title ON albums(title);
CREATE INDEX idx_artists_name ON artists(name);
CREATE INDEX idx_playlists_parent ON playlists(parent_persistent_id);
CREATE INDEX idx_playlists_name ON playlists(name);
CREATE INDEX idx_playlists_kind ON playlists(kind);
CREATE INDEX idx_playlist_items_track ON playlist_items(track_persistent_id);
CREATE INDEX idx_smart_playlist_rules_group ON smart_playlist_rules(playlist_persistent_id, group_id);

CREATE VIEW v_playlist_tracks AS
SELECT
    p.persistent_id AS playlist_persistent_id,
    p.name AS playlist_name,
    p.kind AS playlist_kind,
    p.system_kind AS playlist_system_kind,
    pi.position AS position,
    t.persistent_id AS track_persistent_id,
    t.title AS track_title,
    t.artist AS track_artist,
    t.album AS track_album,
    t.duration_ms AS duration_ms,
    t.playlist_only AS track_playlist_only,
    t.store_track_adam_id AS store_track_adam_id
FROM playlist_items pi
JOIN playlists p ON p.persistent_id = pi.playlist_persistent_id
LEFT JOIN tracks t ON t.persistent_id = pi.track_persistent_id
WHERE p.is_master = 0
  AND p.is_folder = 0
  AND p.system_kind_raw != {hidden_cloud_kind}
ORDER BY pi.playlist_persistent_id, pi.position;

CREATE VIEW v_tracks_enriched AS
SELECT
    t.*,
    al.title AS linked_album_title,
    al.catalog_genre AS album_catalog_genre,
    al.suggestion_flag AS album_suggestion_flag,
    ar.name AS linked_artist_name,
    ar.suggestion_flag AS artist_suggestion_flag
FROM tracks t
LEFT JOIN albums al ON al.persistent_id = t.album_persistent_id
LEFT JOIN artists ar ON ar.persistent_id = t.artist_persistent_id;"
    ))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::model::{
        AudioTraits, CatalogAlbumType, CloudDeletionKind, CloudLibraryState, CloudStatus,
        ContentRating, DownloadedStatus, EmbeddedArtworkKind, MediaKind, PlaylistKind,
        PlaylistShareMode, SmartConjunction, SmartField, SmartLimitUnit, SmartOperator,
        SmartRuleValue, SmartSelectionMethod, SortMode, SuggestionFlag,
    };

    #[test]
    fn format_persistent_id_hex_matches_display() {
        for raw in [
            0u64,
            1,
            0x2112_0000_0000_0010,
            0x0123_4567_89AB_CDEF,
            u64::MAX,
        ] {
            let pid = PersistentId(raw);
            let buf = format_persistent_id_hex(pid);
            let formatted = persistent_id_as_str(&buf).expect("valid ASCII hex");
            assert_eq!(formatted, pid.to_string());
        }
    }

    #[test]
    fn schema_collector_rejects_duplicate_columns() {
        let err = SchemaCollector::collect::<()>("dup_test", |(), s| {
            s.col("title", &String::new())?;
            s.col("title", &String::new())
        })
        .err()
        .expect("duplicate column must be rejected");
        assert!(matches!(err, MusicDbError::Sqlite(_)));

        let enum_err = SchemaCollector::collect::<()>("dup_enum_test", |(), s| {
            s.col("status_raw", &0u32)?;
            s.enum_pair("status", 0u32, "None")
        })
        .err()
        .expect("duplicate enum_pair raw column must be rejected");
        assert!(matches!(enum_err, MusicDbError::Sqlite(_)));
    }

    fn rush_condition(field_id: u32, field: SmartField, text: &str) -> SmartRuleNode {
        SmartRuleNode::Condition(SmartCondition {
            field_id,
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
                image_format: crate::model::ArtworkImageFormat::Jpeg,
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
                rush_condition(0x04, SmartField::Artist, "Rush"),
                SmartRuleNode::Group(SmartRuleGroup {
                    conjunction: SmartConjunction::Any,
                    negated: false,
                    rules: vec![
                        rush_condition(0x03, SmartField::Album, "Moving Pictures"),
                        SmartRuleNode::Group(SmartRuleGroup {
                            conjunction: SmartConjunction::All,
                            negated: true,
                            rules: vec![rush_condition(0x02, SmartField::Title, "Live")],
                        }),
                    ],
                }),
                SmartRuleNode::Group(SmartRuleGroup {
                    conjunction: SmartConjunction::Any,
                    negated: false,
                    rules: vec![rush_condition(0x08, SmartField::Genre, "Rock")],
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
                    image_format: crate::model::ArtworkImageFormat::Png,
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
                    visible_columns: vec!["Title".to_owned()],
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
                image_format: crate::model::ArtworkImageFormat::Jpeg,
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
                image_format: crate::model::ArtworkImageFormat::Jpeg,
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
    struct SmartRuleGroupRow {
        group_id: i64,
        parent_group_id: Option<i64>,
        position: i64,
        depth: i64,
        conjunction: String,
        negated: i64,
    }

    #[derive(Debug, PartialEq, Eq)]
    struct SmartRuleRow {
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

        let (vid_w, eq_raw, extra): (Option<i64>, Option<String>, Option<String>) = conn
            .query_row(
                "SELECT video_width, equalizer_raw, extra_strings_json
                 FROM tracks WHERE persistent_id = 'DD00000000000002'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .expect("query nullable track sub-structs");
        assert_eq!((vid_w, eq_raw, extra), (None, None, None));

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
    struct ArtworkCacheRow {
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
                Ok(ArtworkCacheRow {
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
            ArtworkCacheRow {
                source_kind: Some(12),
                cache_state: Some(8),
                size_kind: Some(1),
                image_format_raw: Some(1),
                image_format: Some("Jpeg".to_owned()),
            }
        );
        assert_eq!(
            query_cache("tracks", "DD00000000000002"),
            ArtworkCacheRow {
                source_kind: None,
                cache_state: None,
                size_kind: None,
                image_format_raw: None,
                image_format: None,
            }
        );
        assert_eq!(
            query_cache("artists", "BB00000000002112"),
            ArtworkCacheRow {
                source_kind: Some(45),
                cache_state: Some(5),
                size_kind: Some(1),
                image_format_raw: Some(1),
                image_format: Some("Jpeg".to_owned()),
            }
        );
        assert_eq!(
            query_cache("playlists", "CC00000000000003"),
            ArtworkCacheRow {
                source_kind: Some(60),
                cache_state: Some(8),
                size_kind: Some(1),
                image_format_raw: Some(2),
                image_format: Some("Png".to_owned()),
            }
        );
        assert_eq!(
            query_cache("playlists", "CC00000000000004"),
            ArtworkCacheRow {
                source_kind: None,
                cache_state: None,
                size_kind: None,
                image_format_raw: None,
                image_format: None,
            }
        );
        assert_eq!(
            query_cache("social_profiles", "EE00000000002112"),
            ArtworkCacheRow {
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
        smart_playlist_json: Option<String>,
        view_as: Option<String>,
        view_preferences_json: Option<String>,
    }

    fn assert_library_metadata_columns(conn: &Connection) {
        let meta_row: (i64, Option<i64>, Option<i64>, Option<i64>) = conn
            .query_row(
                "SELECT file_size, active_account_id, cloud_library_account_id, store_account_id
                 FROM library_metadata",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .expect("query library_metadata file_size and account IDs");
        assert_eq!(
            meta_row,
            (211_200, Some(1_000_001), Some(1_000_002), Some(1_000_003))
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

        let std_opts = conn
            .query_row(
                "SELECT smart_live_updating, smart_is_genius, smart_limit_unit_raw,
                        smart_limit_unit, smart_playlist_json, view_as, view_preferences_json
                 FROM playlists WHERE persistent_id = 'CC00000000000004'",
                [],
                |r| {
                    Ok(StandardPlaylistOptsRow {
                        smart_live_updating: r.get(0)?,
                        smart_is_genius: r.get(1)?,
                        smart_limit_unit_raw: r.get(2)?,
                        smart_limit_unit: r.get(3)?,
                        smart_playlist_json: r.get(4)?,
                        view_as: r.get(5)?,
                        view_preferences_json: r.get(6)?,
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
                smart_playlist_json: None,
                view_as: None,
                view_preferences_json: None,
            }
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
        let groups: Vec<SmartRuleGroupRow> = group_stmt
            .query_map([], |r| {
                Ok(SmartRuleGroupRow {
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
                SmartRuleGroupRow {
                    group_id: 0,
                    parent_group_id: None,
                    position: 0,
                    depth: 0,
                    conjunction: "All".to_owned(),
                    negated: 0,
                },
                SmartRuleGroupRow {
                    group_id: 1,
                    parent_group_id: Some(0),
                    position: 1,
                    depth: 1,
                    conjunction: "Any".to_owned(),
                    negated: 0,
                },
                SmartRuleGroupRow {
                    group_id: 2,
                    parent_group_id: Some(1),
                    position: 1,
                    depth: 2,
                    conjunction: "All".to_owned(),
                    negated: 1,
                },
                SmartRuleGroupRow {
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
        let rules: Vec<SmartRuleRow> = rule_stmt
            .query_map([], |r| {
                Ok(SmartRuleRow {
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
                SmartRuleRow {
                    rule_index: 0,
                    group_id: 0,
                    position: 0,
                    field_raw: 0x04,
                    field: "Artist".to_owned(),
                    operator_raw: 0x0100_0002,
                    operator: "Contains".to_owned(),
                },
                SmartRuleRow {
                    rule_index: 1,
                    group_id: 1,
                    position: 0,
                    field_raw: 0x03,
                    field: "Album".to_owned(),
                    operator_raw: 0x0100_0002,
                    operator: "Contains".to_owned(),
                },
                SmartRuleRow {
                    rule_index: 2,
                    group_id: 2,
                    position: 0,
                    field_raw: 0x02,
                    field: "Title".to_owned(),
                    operator_raw: 0x0100_0002,
                    operator: "Contains".to_owned(),
                },
                SmartRuleRow {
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
    fn export_sqlite_schema_parity_enums_views_and_rule_groups() {
        let lib = build_rush_fixture();
        let schemas = EntitySchemas::build().expect("entity schemas must build");

        let dir = tempfile::tempdir().expect("create tempdir");
        let db_path = dir.path().join("rush_schema_test.sqlite");
        lib.export_sqlite(&db_path).expect("export_sqlite");

        let conn = Connection::open(&db_path).expect("open sqlite");

        let user_version: i32 = conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .expect("query user_version");
        assert_eq!(user_version, SQLITE_SCHEMA_VERSION);

        for schema in schemas.all() {
            let mut stmt = conn
                .prepare(&format!("PRAGMA table_info({})", schema.table))
                .expect("prepare table_info");
            let actual_cols = stmt
                .query_map([], |row| row.get::<_, String>(1))
                .expect("query table_info")
                .count();
            assert_eq!(
                actual_cols,
                schema.column_count(),
                "column count mismatch on table {}",
                schema.table
            );
        }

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
        groups: &[SmartRuleGroupRow],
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
        let groups: Vec<SmartRuleGroupRow> = g_stmt
            .query_map([pid], |r| {
                Ok(SmartRuleGroupRow {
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
                        field_id: field_raw,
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
                            vec![rush_condition(0x04, SmartField::Artist, "Rush")],
                        )),
                        SmartRuleNode::Group(smart_group(
                            SmartConjunction::Any,
                            true,
                            vec![rush_condition(0x03, SmartField::Album, "Signals")],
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
                                rush_condition(0x02, SmartField::Title, "Subdivisions"),
                                rush_condition(0x02, SmartField::Title, "Analog Kid"),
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
                        rush_condition(0x04, SmartField::Artist, "Rush"),
                        SmartRuleNode::Group(smart_group(
                            SmartConjunction::Any,
                            false,
                            vec![
                                rush_condition(0x03, SmartField::Album, "2112"),
                                rush_condition(0x03, SmartField::Album, "Hemispheres"),
                            ],
                        )),
                        rush_condition(0x08, SmartField::Genre, "Progressive Rock"),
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
                        rush_condition(0x02, SmartField::Title, "La Villa Strangiato"),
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
