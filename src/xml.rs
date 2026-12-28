//! Streaming `iTunes Music Library.xml` exporter ([`Library::export_itunes_xml`], [`write_itunes_xml`]).
//!
//! Produces a conservative Apple Property List XML document matching native iTunes / Apple Music
//! export conventions so both strict plist parsers (`plist`, Python `plistlib`, Go `dhowden/itl`)
//! and streaming XML consumers (Mixxx, Lyrion / Slimserver, Rekordbox, Traktor, `libpytunes`)
//! parse the output without choking:
//!
//! - Exact Apple DTD and single-line `<key>...</key><value>...</value>` formatting.
//! - Exact Apple key ordering (`Tracks` before `Playlists`; playlist `Name` first and
//!   `Playlist Items` strictly last and omitted when empty).
//! - Parent playlist folders emitted topologically before their child playlists.
//! - Track boolean flags emitted only when `true` (never `<false/>`); playlist `Visible` emitted
//!   only when `false`.
//! - Whole-second UTC `<date>YYYY-MM-DDTHH:MM:SSZ</date>` timestamps (no fractional seconds).
//! - Deterministic synthetic integer `Track ID` / `Playlist ID` values with dangling playlist item
//!   references dropped.
//! - Big-endian 112-byte `Smart Info` and `SLst` `Smart Criteria` `<data>` blobs on Smart Playlists.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, BufWriter, Cursor, Write};
use std::path::{Path, PathBuf};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use binrw::BinWrite;
use jiff::Timestamp;
use quick_xml::Writer as QuickXmlWriter;
use quick_xml::events::{BytesDecl, BytesEnd, BytesStart, BytesText, Event as XmlEvent};

use crate::error::{MusicDbError, Result};
use crate::model::{
    Album, ContentRating, DistinguishedPlaylistKind, Library, MediaKind, PersistentId, Playlist,
    SmartCondition, SmartField, SmartOperatorFlags, SmartPlaylistConfig, SmartRuleGroup,
    SmartRuleNode, SmartRuleValue, SuggestionFlag, Track,
};
use crate::sections::{
    AppleTimestamp, SlstSection, SmartPlaylistRule, SmartPlaylistRuleArguments, SmartRuleChild,
    Unknown,
};

const PLIST_DOCTYPE: &str = "plist PUBLIC \"-//Apple Computer//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\"";

/// Apple's `SLst` sentinel timestamp (`0x2DAE_2DAE_2DAE_2DAE`) meaning "current time" in
/// rolling relative-time rules (`in the last N days/weeks/months`).
const SLST_RELATIVE_NOW_SENTINEL: i64 = 0x2DAE_2DAE_2DAE_2DAE_u64.cast_signed();

/// Strategy for rewriting local `Location` and `Music Folder` `file://` URLs during XML export.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ItunesXmlLocationRewrite {
    /// Keep each track's original local `file://` URL verbatim (or synthesize `file://localhost/...`
    /// from [`Track::local_location`] when only `book_path` or `legacy_file_path` is present).
    #[default]
    Original,
    /// Resolve tracks residing inside the library's media folder beneath the supplied directory
    /// (via [`crate::TrackLocation::resolve_under_media_folder`]) and rewrite `Music Folder` to
    /// match; tracks outside the media folder fall back to their original location.
    MediaRoot(PathBuf),
    /// Rebase every local track's [`crate::TrackLocation::root_relative_path`] (and `Music Folder`)
    /// onto the supplied root directory (for example, mapping a Windows drive `C:/` onto
    /// `/mnt/windows` on Linux).
    RebaseRoot(PathBuf),
}

/// Configuration for [`write_itunes_xml`] and [`Library::export_itunes_xml_with_options`].
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItunesXmlOptions {
    /// Override for the top-level `Date` timestamp.
    ///
    /// Defaults to [`crate::LibraryMetadata::date_modified`] if present, or current UTC time.
    pub export_date: Option<Timestamp>,
    /// How local track `Location` URLs and `Music Folder` are emitted or rewritten.
    pub location_rewrite: ItunesXmlLocationRewrite,
    /// Whether to include cloud-only / remote tracks (`Track Type = Remote`, no `Location`).
    ///
    /// Defaults to `true` to match Apple's native XML export. Set to `false` for local-only DJ or
    /// server imports.
    pub include_remote_tracks: bool,
    /// Whether to emit base64 `Smart Info` and `Smart Criteria` `<data>` blobs on Smart Playlists.
    ///
    /// Defaults to `true`.
    pub include_smart_data: bool,
}

impl Default for ItunesXmlOptions {
    fn default() -> Self {
        Self {
            export_date: None,
            location_rewrite: ItunesXmlLocationRewrite::Original,
            include_remote_tracks: true,
            include_smart_data: true,
        }
    }
}

/// Writes `library` in `iTunes Music Library.xml` format directly to `writer`.
///
/// Streams XML incrementally with O(1) extra buffer memory beyond the caller's writer and compact
/// ID lookup maps. Wrap unbuffered writers (such as [`File`]) in [`BufWriter`] for best throughput.
///
/// # Errors
/// Returns [`MusicDbError::Io`] if writing to `writer` fails.
pub fn write_itunes_xml<W: Write>(
    library: &Library,
    writer: W,
    options: &ItunesXmlOptions,
) -> Result<()> {
    let mut xml = XmlPlistWriter::new(writer);
    xml.write_header()?;

    // Filter tracks if remote items are excluded, and assign deterministic 1-based integer Track IDs.
    let mut exported_tracks: Vec<(u32, &Track)> = Vec::with_capacity(library.tracks.len());
    let mut track_id_by_pid: HashMap<PersistentId, u32> =
        HashMap::with_capacity(library.tracks.len());
    let mut next_id: u32 = 1;
    for track in &library.tracks {
        let track_type = resolve_track_type(track);
        if !options.include_remote_tracks && track_type == XmlTrackType::Remote {
            continue;
        }
        let id = next_id;
        next_id = next_id.saturating_add(1);
        track_id_by_pid.insert(track.persistent_id, id);
        exported_tracks.push((id, track));
    }

    let albums_by_pid: HashMap<PersistentId, &Album> =
        library.albums.iter().map(|a| (a.persistent_id, a)).collect();

    xml.open_dict()?;
    write_library_header(&mut xml, library, options)?;

    // Top-level Tracks dictionary (must precede Playlists for Mixxx and Slimserver).
    xml.write_key_line("Tracks")?;
    xml.open_dict()?;
    for (track_id, track) in &exported_tracks {
        let album = track
            .album_persistent_id
            .and_then(|pid| albums_by_pid.get(&pid).copied());
        xml.write_key_line(&track_id.to_string())?;
        xml.open_dict()?;
        write_track(&mut xml, library, *track_id, track, album, options)?;
        xml.close_dict()?;
    }
    xml.close_dict()?;

    // Top-level Playlists array (folders ordered topologically before children for Mixxx).
    let ordered_playlists = topological_playlists(&library.playlists);
    xml.write_key_line("Playlists")?;
    xml.open_array()?;
    for playlist in ordered_playlists {
        let playlist_id = next_id;
        next_id = next_id.saturating_add(1);
        xml.open_dict()?;
        write_playlist(&mut xml, playlist_id, playlist, &track_id_by_pid, options)?;
        xml.close_dict()?;
    }
    xml.close_array()?;

    xml.close_dict()?;
    xml.write_footer()?;
    xml.flush()?;
    Ok(())
}

impl Library {
    /// Streams this library as an `iTunes Music Library.xml` document to `writer`.
    ///
    /// # Errors
    /// Returns [`MusicDbError::Io`] if writing to `writer` fails.
    pub fn write_itunes_xml<W: Write>(&self, writer: W, options: &ItunesXmlOptions) -> Result<()> {
        write_itunes_xml(self, writer, options)
    }

    /// Exports this library to an `iTunes Music Library.xml` file at `path` using default options.
    ///
    /// Streams to a sibling temporary file and atomically renames it into place on completion.
    ///
    /// # Errors
    /// Returns [`MusicDbError::Io`] if creating, writing, or renaming the output file fails.
    pub fn export_itunes_xml(&self, path: impl AsRef<Path>) -> Result<()> {
        self.export_itunes_xml_with_options(path, &ItunesXmlOptions::default())
    }

    /// Exports this library to an `iTunes Music Library.xml` file at `path` with custom
    /// [`ItunesXmlOptions`].
    ///
    /// Streams to a sibling temporary file and atomically renames it into place on completion.
    ///
    /// # Errors
    /// Returns [`MusicDbError::Io`] if creating, writing, or renaming the output file fails.
    pub fn export_itunes_xml_with_options(
        &self,
        path: impl AsRef<Path>,
        options: &ItunesXmlOptions,
    ) -> Result<()> {
        let final_path = path.as_ref();
        let temp_path = crate::temp_sibling_path(final_path, "iTunes Music Library.xml");
        let _ = fs::remove_file(&temp_path);

        let write_res = (|| -> Result<()> {
            let file = File::create(&temp_path)?;
            let mut writer = BufWriter::with_capacity(64 * 1024, file);
            write_itunes_xml(self, &mut writer, options)?;
            writer.flush()?;
            Ok(())
        })();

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
}

fn write_library_header<W: Write>(
    xml: &mut XmlPlistWriter<W>,
    library: &Library,
    options: &ItunesXmlOptions,
) -> io::Result<()> {
    let meta = &library.metadata;
    xml.write_key_int("Major Version", 1)?;
    xml.write_key_int("Minor Version", 1)?;
    let export_date = options
        .export_date
        .or(meta.date_modified)
        .unwrap_or_else(current_utc_timestamp);
    xml.write_key_date("Date", export_date)?;
    if !meta.app_version.is_empty() {
        xml.write_key_string("Application Version", &meta.app_version)?;
    }
    xml.write_key_int("Features", 5)?;
    xml.write_key_bool("Show Content Ratings", true)?;
    xml.write_key_string("Library Persistent ID", &meta.persistent_id.to_string())?;
    if let Some(music_folder) = resolve_music_folder_url(library, options) {
        xml.write_key_string("Music Folder", &music_folder)?;
    }
    Ok(())
}

fn current_utc_timestamp() -> Timestamp {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|dur| i64::try_from(dur.as_secs()).ok())
        .and_then(|secs| Timestamp::from_second(secs).ok())
        .unwrap_or(Timestamp::UNIX_EPOCH)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum XmlTrackType {
    File,
    Remote,
    Url,
}

impl XmlTrackType {
    const fn as_str(self) -> &'static str {
        match self {
            Self::File => "File",
            Self::Remote => "Remote",
            Self::Url => "URL",
        }
    }
}

fn resolve_track_type(track: &Track) -> XmlTrackType {
    if track.local_location().is_some() {
        XmlTrackType::File
    } else if track
        .file_url
        .as_deref()
        .is_some_and(|u| u.starts_with("http://") || u.starts_with("https://"))
    {
        XmlTrackType::Url
    } else {
        XmlTrackType::Remote
    }
}

fn resolve_track_location_url(
    library: &Library,
    track: &Track,
    track_type: XmlTrackType,
    options: &ItunesXmlOptions,
) -> Option<String> {
    match track_type {
        XmlTrackType::Remote => None,
        XmlTrackType::Url => track.file_url.clone(),
        XmlTrackType::File => {
            let loc = library.track_location(track)?;
            match &options.location_rewrite {
                ItunesXmlLocationRewrite::Original => {
                    if let Some(url) = track.file_url.as_deref()
                        && url.starts_with("file://")
                    {
                        return Some(url.to_string());
                    }
                    Some(encode_file_localhost_url(loc.path(), false))
                }
                ItunesXmlLocationRewrite::MediaRoot(root) => {
                    if let Some(resolved) = loc.resolve_under_media_folder(root) {
                        Some(path_to_file_localhost_url(&resolved, false))
                    } else if let Some(url) = track.file_url.as_deref()
                        && url.starts_with("file://")
                    {
                        Some(url.to_string())
                    } else {
                        Some(encode_file_localhost_url(loc.path(), false))
                    }
                }
                ItunesXmlLocationRewrite::RebaseRoot(root) => {
                    if let Some(rebased) = loc.rebase_root(root) {
                        Some(path_to_file_localhost_url(&rebased, false))
                    } else {
                        Some(encode_file_localhost_url(loc.path(), false))
                    }
                }
            }
        }
    }
}

fn resolve_music_folder_url(library: &Library, options: &ItunesXmlOptions) -> Option<String> {
    match &options.location_rewrite {
        ItunesXmlLocationRewrite::Original => {
            if let Some(uri) = library.metadata.media_folder_uri.as_deref()
                && !uri.is_empty()
            {
                return Some(ensure_trailing_slash(uri));
            }
            library
                .metadata
                .media_folder_path
                .as_deref()
                .filter(|p| !p.is_empty())
                .map(|p| encode_file_localhost_url(&p.replace('\\', "/"), true))
        }
        ItunesXmlLocationRewrite::MediaRoot(root) => Some(path_to_file_localhost_url(root, true)),
        ItunesXmlLocationRewrite::RebaseRoot(root) => {
            // Rebase the library's recorded media folder if available, otherwise use the root directly.
            let synthetic = Track {
                file_url: library.metadata.media_folder_uri.clone(),
                legacy_file_path: library.metadata.media_folder_path.clone(),
                ..Track::default()
            };
            if let Some(loc) = synthetic.local_location()
                && let Some(rebased) = loc.rebase_root(root)
            {
                return Some(path_to_file_localhost_url(&rebased, true));
            }
            Some(path_to_file_localhost_url(root, true))
        }
    }
}

fn ensure_trailing_slash(url: &str) -> String {
    if url.ends_with('/') {
        url.to_string()
    } else {
        format!("{url}/")
    }
}

fn path_to_file_localhost_url(path: &Path, trailing_slash: bool) -> String {
    let raw = path.to_string_lossy().replace('\\', "/");
    encode_file_localhost_url(&raw, trailing_slash)
}

/// Encodes a forward-slash filesystem path (POSIX `/Users/...` or Windows `C:/Users/...`) into
/// Apple's `file://localhost/...` RFC-3986 percent-encoded URL form.
fn encode_file_localhost_url(path: &str, trailing_slash: bool) -> String {
    let mut out = String::with_capacity(path.len() + 24);
    out.push_str("file://localhost/");

    let trimmed = path.strip_prefix('/').unwrap_or(path);
    let bytes = trimmed.as_bytes();
    let is_windows_drive = matches!(bytes, [first, b':', ..] if first.is_ascii_alphabetic());

    for (idx, &b) in bytes.iter().enumerate() {
        let keep_unencoded = matches!(
            b,
            b'A'..=b'Z'
                | b'a'..=b'z'
                | b'0'..=b'9'
                | b'-'
                | b'.'
                | b'_'
                | b'~'
                | b'/'
                | b'!'
                | b'$'
                | b'&'
                | b'\''
                | b'('
                | b')'
                | b'*'
                | b'+'
                | b','
                | b';'
                | b'='
                | b'@'
        ) || (idx == 1 && is_windows_drive);
        if keep_unencoded {
            out.push(char::from(b));
        } else {
            let _ = std::fmt::Write::write_fmt(&mut out, format_args!("%{b:02X}"));
        }
    }

    if trailing_slash && !out.ends_with('/') {
        out.push('/');
    }
    out
}

#[expect(
    clippy::too_many_lines,
    reason = "flat 1:1 Apple iTunes Music Library.xml Track field table in canonical Apple key order"
)]
fn write_track<W: Write>(
    xml: &mut XmlPlistWriter<W>,
    library: &Library,
    track_id: u32,
    track: &Track,
    album: Option<&Album>,
    options: &ItunesXmlOptions,
) -> io::Result<()> {
    xml.write_key_int("Track ID", i64::from(track_id))?;
    write_opt_str(xml, "Name", track.title.as_deref())?;
    write_opt_str(xml, "Artist", track.artist.as_deref())?;
    write_opt_str(xml, "Album Artist", track.album_artist.as_deref())?;
    write_opt_str(xml, "Composer", track.composer.as_deref())?;
    write_opt_str(xml, "Album", track.album.as_deref())?;
    write_opt_str(xml, "Grouping", track.grouping.as_deref())?;
    write_opt_str(xml, "Genre", track.genre.as_deref())?;
    write_opt_str(xml, "Kind", track.kind.as_deref())?;

    if let Some(size) = track.file_size.filter(|&v| v > 0) {
        xml.write_key_int("Size", i64::from(size))?;
    }
    if let Some(ms) = track.duration_ms.filter(|&v| v > 0) {
        xml.write_key_int("Total Time", i64::from(ms))?;
    }
    if track.playback_start_ms > 0 {
        xml.write_key_int("Start Time", i64::from(track.playback_start_ms))?;
    }
    if track.playback_stop_ms > 0 {
        xml.write_key_int("Stop Time", i64::from(track.playback_stop_ms))?;
    }
    if track.disc_number > 0 {
        xml.write_key_int("Disc Number", i64::from(track.disc_number))?;
    }
    if track.disc_total > 0 {
        xml.write_key_int("Disc Count", i64::from(track.disc_total))?;
    }
    if track.track_number > 0 {
        xml.write_key_int("Track Number", i64::from(track.track_number))?;
    }
    if track.track_total > 0 {
        xml.write_key_int("Track Count", i64::from(track.track_total))?;
    }
    if track.year > 0 {
        xml.write_key_int("Year", i64::from(track.year))?;
    }
    if track.bpm > 0 {
        xml.write_key_int("BPM", i64::from(track.bpm))?;
    }
    if let Some(ts) = track.date_modified {
        xml.write_key_date("Date Modified", ts)?;
    }
    if let Some(ts) = track.date_added {
        xml.write_key_date("Date Added", ts)?;
    }
    if let Some(br) = track.bit_rate.filter(|&v| v > 0) {
        xml.write_key_int("Bit Rate", i64::from(br))?;
    }
    if let Some(sr) = track.sample_rate
        && sr.is_finite()
        && sr > 0.0
    {
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "sample rate is checked finite and positive, clamped to u32::MAX"
        )]
        let hz = sr.round().min(f32::from(u16::MAX) * 65_536.0) as u64;
        if let Ok(hz_i64) = i64::try_from(hz)
            && hz_i64 > 0
        {
            xml.write_key_int("Sample Rate", hz_i64)?;
        }
    }
    if track.volume_adjustment != 0 {
        xml.write_key_int("Volume Adjustment", i64::from(track.volume_adjustment))?;
    }
    if track.part_of_gapless_album {
        xml.write_key_bool("Part Of Gapless Album", true)?;
    }
    write_opt_str(xml, "Comments", track.comments.as_deref())?;

    write_track_play_skip_and_ratings(xml, track, album, library.metadata.timezone_offset_seconds)?;

    if let Some(ts) = track.date_released {
        xml.write_key_date("Release Date", ts)?;
    }
    if let Some(norm) = track.normalization.filter(|&v| v > 0) {
        xml.write_key_int("Normalization", i64::from(norm))?;
    }
    if track.album_is_compilation {
        xml.write_key_bool("Compilation", true)?;
    }
    if let Some(count) = track.artwork_count.filter(|&v| v > 0) {
        xml.write_key_int("Artwork Count", i64::from(count))?;
    }

    write_opt_str(xml, "Work", track.work_name.as_deref())?;
    write_opt_str(xml, "Movement Name", track.movement_name.as_deref())?;
    if track.movement_number > 0 {
        xml.write_key_int("Movement Number", i64::from(track.movement_number))?;
    }
    if track.movement_total > 0 {
        xml.write_key_int("Movement Count", i64::from(track.movement_total))?;
    }

    write_opt_str(xml, "Sort Name", track.sort_title.as_deref())?;
    write_opt_str(xml, "Sort Album", track.sort_album.as_deref())?;
    write_opt_str(xml, "Sort Artist", track.sort_artist.as_deref())?;
    write_opt_str(xml, "Sort Album Artist", track.sort_album_artist.as_deref())?;
    write_opt_str(xml, "Sort Composer", track.sort_composer.as_deref())?;

    write_track_flags_and_media_kind(xml, track)?;

    xml.write_key_string("Persistent ID", &track.persistent_id.to_string())?;

    let track_type = resolve_track_type(track);
    xml.write_key_string("Track Type", track_type.as_str())?;

    if let Some(ft) = fourcc_to_u32(track.file_type_fourcc.as_deref()) {
        xml.write_key_int("File Type", i64::from(ft))?;
    }
    if let Some(ffc) = track.file_folder_count.filter(|&v| v > 0) {
        xml.write_key_int("File Folder Count", i64::from(ffc))?;
    }
    if let Some(lfc) = track.library_folder_count.filter(|&v| v > 0) {
        xml.write_key_int("Library Folder Count", i64::from(lfc))?;
    }
    if let Some(location) = resolve_track_location_url(library, track, track_type, options) {
        xml.write_key_string("Location", &location)?;
    }

    Ok(())
}

fn write_track_play_skip_and_ratings<W: Write>(
    xml: &mut XmlPlistWriter<W>,
    track: &Track,
    album: Option<&Album>,
    timezone_offset_seconds: i32,
) -> io::Result<()> {
    if let Some(pc) = track.play_count.filter(|&v| v > 0) {
        xml.write_key_int("Play Count", i64::from(pc))?;
    }
    if let Some(ts) = track.date_last_played {
        if let Some(apple_local_secs) =
            timestamp_to_apple_local_epoch_secs(ts, timezone_offset_seconds)
        {
            xml.write_key_int("Play Date", apple_local_secs)?;
        }
        xml.write_key_date("Play Date UTC", ts)?;
    }
    if let Some(sc) = track.skip_count.filter(|&v| v > 0) {
        xml.write_key_int("Skip Count", i64::from(sc))?;
    }
    if let Some(ts) = track.date_last_skipped {
        xml.write_key_date("Skip Date", ts)?;
    }

    // Track rating & computed inheritance from album (100% corpus bijection):
    // emit explicit track rating without Rating Computed; if track is unrated and the album
    // has a non-zero rating, emit album rating + Rating Computed = true.
    let album_rating = album.map_or(0, |a| a.star_rating);
    if track.star_rating > 0 {
        xml.write_key_int("Rating", i64::from(track.star_rating))?;
    } else if album_rating > 0 {
        xml.write_key_int("Rating", i64::from(album_rating))?;
        xml.write_key_bool("Rating Computed", true)?;
    }

    if let Some(alb) = album {
        if alb.star_rating > 0 {
            xml.write_key_int("Album Rating", i64::from(alb.star_rating))?;
            if alb.star_rating_is_computed {
                xml.write_key_bool("Album Rating Computed", true)?;
            }
        }
        match alb.suggestion_flag {
            SuggestionFlag::Favorite => xml.write_key_bool("Album Loved", true)?,
            SuggestionFlag::SuggestLess => xml.write_key_bool("Album Disliked", true)?,
            _ => {}
        }
    }

    match track.suggestion_flag {
        SuggestionFlag::Favorite => xml.write_key_bool("Loved", true)?,
        SuggestionFlag::SuggestLess => xml.write_key_bool("Disliked", true)?,
        _ => {}
    }

    Ok(())
}

fn write_track_flags_and_media_kind<W: Write>(
    xml: &mut XmlPlistWriter<W>,
    track: &Track,
) -> io::Result<()> {
    match track.content_advisory {
        ContentRating::Explicit => xml.write_key_bool("Explicit", true)?,
        ContentRating::Clean => xml.write_key_bool("Clean", true)?,
        _ => {}
    }
    if track.disabled {
        xml.write_key_bool("Disabled", true)?;
    }
    if track.skip_when_shuffling {
        xml.write_key_bool("Skip When Shuffling", true)?;
    }
    if track.playlist_only {
        xml.write_key_bool("Playlist Only", true)?;
    }
    if track.purchased {
        xml.write_key_bool("Purchased", true)?;
    }
    if track
        .drm
        .as_ref()
        .is_some_and(crate::model::TrackDrmInfo::is_protected)
    {
        xml.write_key_bool("Protected", true)?;
    }
    if track.is_itunes_matched == Some(true) {
        xml.write_key_bool("Matched", true)?;
    }
    if track.is_apple_music_catalog == Some(true) {
        xml.write_key_bool("Apple Music", true)?;
    }

    write_track_media_and_video(xml, track)
}

fn write_track_media_and_video<W: Write>(
    xml: &mut XmlPlistWriter<W>,
    track: &Track,
) -> io::Result<()> {
    let mut has_video = false;
    let is_episodic_or_video = match track.media_type {
        MediaKind::Podcast | MediaKind::MusicOrPodcast => {
            xml.write_key_bool("Podcast", true)?;
            true
        }
        MediaKind::Audiobook => {
            xml.write_key_bool("Audiobook", true)?;
            true
        }
        MediaKind::Movie => {
            xml.write_key_bool("Movie", true)?;
            has_video = true;
            true
        }
        MediaKind::MusicVideo => {
            xml.write_key_bool("Music Video", true)?;
            has_video = true;
            true
        }
        MediaKind::TvShow => {
            xml.write_key_bool("TV Show", true)?;
            has_video = true;
            true
        }
        _ => false,
    };

    if let Some(season) = track.season_number.filter(|&v| v > 0) {
        xml.write_key_int("Season", i64::from(season))?;
    }
    if let Some(ep) = track.episode_number
        && ep.is_finite()
        && ep > 0.0
    {
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "episode number is checked finite and positive"
        )]
        let ep_int = ep.round() as u32;
        if ep_int > 0 {
            xml.write_key_int("Episode Order", i64::from(ep_int))?;
        }
    }

    if let Some(vi) = &track.video_info {
        has_video = true;
        if vi.height >= 720 {
            xml.write_key_bool("HD", true)?;
        }
        if vi.width > 0 {
            xml.write_key_int("Video Width", i64::from(vi.width))?;
        }
        if vi.height > 0 {
            xml.write_key_int("Video Height", i64::from(vi.height))?;
        }
    }
    if has_video {
        xml.write_key_bool("Has Video", true)?;
    }
    if is_episodic_or_video && !track.has_been_played && track.play_count.unwrap_or(0) == 0 {
        xml.write_key_bool("Unplayed", true)?;
    }

    Ok(())
}

fn write_playlist<W: Write>(
    xml: &mut XmlPlistWriter<W>,
    playlist_id: u32,
    playlist: &Playlist,
    track_id_by_pid: &HashMap<PersistentId, u32>,
    options: &ItunesXmlOptions,
) -> io::Result<()> {
    // Name MUST appear first (required by Slimserver and Mixxx streaming parsers).
    let display_name = if playlist.is_master
        && matches!(playlist.name.as_deref(), None | Some("" | "####!####"))
    {
        "Library"
    } else {
        playlist.name.as_deref().unwrap_or("")
    };
    xml.write_key_string("Name", display_name)?;
    write_opt_str(xml, "Description", playlist.description.as_deref())?;

    if playlist.is_master {
        xml.write_key_bool("Master", true)?;
    }

    xml.write_key_int("Playlist ID", i64::from(playlist_id))?;
    xml.write_key_string("Playlist Persistent ID", &playlist.persistent_id.to_string())?;
    if let Some(parent_pid) = playlist.parent_persistent_id {
        xml.write_key_string("Parent Persistent ID", &parent_pid.to_string())?;
    }

    if playlist.system_kind != DistinguishedPlaylistKind::None {
        xml.write_key_int("Distinguished Kind", i64::from(playlist.system_kind.raw()))?;
        match playlist.system_kind {
            DistinguishedPlaylistKind::Movies => xml.write_key_bool("Movies", true)?,
            DistinguishedPlaylistKind::TvShows => xml.write_key_bool("TV Shows", true)?,
            DistinguishedPlaylistKind::Music => xml.write_key_bool("Music", true)?,
            DistinguishedPlaylistKind::Audiobooks => xml.write_key_bool("Audiobooks", true)?,
            DistinguishedPlaylistKind::Podcasts => xml.write_key_bool("Podcasts", true)?,
            _ => {}
        }
    }

    if playlist.is_master {
        xml.write_key_bool("Visible", false)?;
    }
    xml.write_key_bool("All Items", true)?;

    if playlist.is_folder {
        xml.write_key_bool("Folder", true)?;
    }
    match playlist.suggestion_flag {
        SuggestionFlag::Favorite => xml.write_key_bool("Loved", true)?,
        SuggestionFlag::SuggestLess => xml.write_key_bool("Disliked", true)?,
        _ => {}
    }

    if options.include_smart_data
        && let Some(smart) = &playlist.smart_playlist
    {
        let smart_info = encode_smart_info_be(smart, playlist.system_kind);
        xml.write_key_data("Smart Info", &smart_info)?;
        if let Some(group) = &smart.rule_group
            && let Some(criteria) = encode_smart_criteria_slst(group)
        {
            xml.write_key_data("Smart Criteria", &criteria)?;
        }
    }

    // Playlist Items MUST appear strictly last (Mixxx breaks out of playlist parsing at `</array>`),
    // and is omitted when empty (matching Apple's native XML).
    let resolved_ids: Vec<u32> = playlist
        .track_persistent_ids
        .iter()
        .filter_map(|pid| track_id_by_pid.get(pid).copied())
        .collect();
    if !resolved_ids.is_empty() {
        xml.write_key_line("Playlist Items")?;
        xml.open_array()?;
        for tid in resolved_ids {
            xml.open_dict()?;
            xml.write_key_int("Track ID", i64::from(tid))?;
            xml.close_dict()?;
        }
        xml.close_array()?;
    }

    Ok(())
}

/// Orders playlists so that parent folders always precede their children (required by Mixxx's
/// single-pass `Parent Persistent ID` lookup), while preserving the original relative order of
/// siblings and breaking any unexpected cycles safely.
fn topological_playlists(playlists: &[Playlist]) -> Vec<&Playlist> {
    let idx_by_pid: HashMap<PersistentId, usize> = playlists
        .iter()
        .enumerate()
        .map(|(i, p)| (p.persistent_id, i))
        .collect();

    let mut visited = vec![false; playlists.len()];
    let mut in_stack = HashSet::new();
    let mut result = Vec::with_capacity(playlists.len());

    for i in 0..playlists.len() {
        visit_playlist(i, playlists, &idx_by_pid, &mut visited, &mut in_stack, &mut result);
    }

    result
}

fn visit_playlist<'a>(
    idx: usize,
    playlists: &'a [Playlist],
    idx_by_pid: &HashMap<PersistentId, usize>,
    visited: &mut [bool],
    in_stack: &mut HashSet<usize>,
    out: &mut Vec<&'a Playlist>,
) {
    let Some(playlist) = playlists.get(idx) else {
        return;
    };
    if visited.get(idx).copied().unwrap_or(true) || !in_stack.insert(idx) {
        return;
    }
    if let Some(parent_pid) = playlist.parent_persistent_id
        && let Some(&parent_idx) = idx_by_pid.get(&parent_pid)
        && parent_idx != idx
    {
        visit_playlist(parent_idx, playlists, idx_by_pid, visited, in_stack, out);
    }
    in_stack.remove(&idx);
    if let Some(slot) = visited.get_mut(idx) {
        *slot = true;
    }
    out.push(playlist);
}

/// Encodes a [`SmartPlaylistConfig`] into Apple's 112-byte **big-endian** XML `Smart Info` blob
/// (corresponding to little-endian `boma 0x00CA` `SmartPlaylistOptions` with `u32` fields at
/// offsets `4..8`, `8..12`, and `16..20`).
fn encode_smart_info_be(
    config: &SmartPlaylistConfig,
    system_kind: DistinguishedPlaylistKind,
) -> [u8; 112] {
    let mut buf = [0u8; 112];
    buf[0] = u8::from(config.live_updating);
    buf[1] = u8::from(config.match_rules);
    buf[2] = u8::from(config.limit.is_some());

    let (unit, count, method, negate) = if let Some(limit) = &config.limit {
        let (method, negate) = limit.selection.to_raw_pair();
        (limit.unit.raw(), limit.count, method, negate)
    } else {
        (3u8, 25u32, 0x02u8, 0u8)
    };

    buf[3] = unit;
    buf[4..8].copy_from_slice(&u32::from(method).to_be_bytes());
    buf[8..12].copy_from_slice(&count.to_be_bytes());
    buf[12] = u8::from(config.match_only_checked_items);
    buf[13] = negate;
    buf[14] = u8::from(config.is_genius);
    buf[15] = 0;

    let unk_16: u32 = if system_kind == DistinguishedPlaylistKind::FavoriteSongs {
        0x7B
    } else {
        0x07
    };
    buf[16..20].copy_from_slice(&unk_16.to_be_bytes());
    buf
}

fn encode_smart_criteria_slst(group: &SmartRuleGroup) -> Option<Vec<u8>> {
    let slst = build_slst_section(group)?;
    let mut cursor = Cursor::new(Vec::new());
    slst.write_be(&mut cursor).ok()?;
    Some(cursor.into_inner())
}

fn build_slst_section(group: &SmartRuleGroup) -> Option<SlstSection> {
    let mut rules = Vec::with_capacity(group.rules.len());
    for node in &group.rules {
        rules.push(build_slst_rule(node)?);
    }
    let rule_count = u32::try_from(rules.len()).ok()?;
    Some(SlstSection {
        unk_4: Unknown(0x0001_0001),
        rule_count,
        conjunction: group.conjunction.raw(),
        unk_16_136: Unknown([0u8; 120]),
        rules,
    })
}

fn build_slst_rule(node: &SmartRuleNode) -> Option<SmartPlaylistRule> {
    match node {
        SmartRuleNode::Group(nested) => {
            let nested_slst = build_slst_section(nested)?;
            let mut probe = Cursor::new(Vec::new());
            nested_slst.write_be(&mut probe).ok()?;
            let child_size = u32::try_from(probe.into_inner().len()).ok()?;
            let comparison_method = if nested.negated {
                SmartOperatorFlags::NEGATE.bits()
            } else {
                0
            };
            Some(SmartPlaylistRule {
                field_id: 0,
                comparison_method,
                is_nested_rule_group: 0x0100_0000,
                unk_12_44: Unknown([0u8; 32]),
                unk_44: Unknown(0),
                unk_48: Unknown(0),
                child_size,
                child: SmartRuleChild::Nested(Box::new(nested_slst)),
            })
        }
        SmartRuleNode::Condition(cond) => build_slst_condition(cond),
    }
}

fn build_slst_condition(cond: &SmartCondition) -> Option<SmartPlaylistRule> {
    let (child, child_size) = match &cond.value {
        SmartRuleValue::Text { text } => {
            let mut raw_bytes = Vec::with_capacity(text.len().saturating_mul(2));
            for unit in text.encode_utf16() {
                raw_bytes.extend_from_slice(&unit.to_be_bytes());
            }
            let size = u32::try_from(raw_bytes.len()).ok()?;
            (SmartRuleChild::StringUtf16Be { raw_bytes }, size)
        }
        SmartRuleValue::Raw { hex } => {
            let raw = hex::decode(hex).ok()?;
            let size = u32::try_from(raw.len()).ok()?;
            (SmartRuleChild::Raw(Unknown(raw)), size)
        }
        other => {
            let args = build_slst_arguments(cond.field, cond.comparison_raw, other);
            (SmartRuleChild::Arguments(args), 68)
        }
    };

    Some(SmartPlaylistRule {
        field_id: cond.field.raw(),
        comparison_method: cond.comparison_raw,
        is_nested_rule_group: 0,
        unk_12_44: Unknown([0u8; 32]),
        unk_44: Unknown(0),
        unk_48: Unknown(0),
        child_size,
        child,
    })
}

fn build_slst_arguments(
    field: SmartField,
    comparison_raw: u32,
    value: &SmartRuleValue,
) -> SmartPlaylistRuleArguments {
    let single = |v: i64| SmartPlaylistRuleArguments {
        arg_0: v,
        arg_1: 1,
        arg_2: 1,
        arg_3: v,
        arg_4: 1,
        arg_5: 1,
        ..SmartPlaylistRuleArguments::default()
    };
    let range = |lo: i64, hi: i64| SmartPlaylistRuleArguments {
        arg_0: lo,
        arg_1: 1,
        arg_2: 1,
        arg_3: hi,
        arg_4: 1,
        arg_5: 1,
        ..SmartPlaylistRuleArguments::default()
    };

    match value {
        SmartRuleValue::Boolean { value: b } => {
            if field == SmartField::Checked {
                // Reverse Layer-2 normalization of `itma[42] checkbox_disabled`.
                let negated = SmartOperatorFlags::from_bits_retain(comparison_raw)
                    .contains(SmartOperatorFlags::NEGATE);
                single(i64::from(negated == *b))
            } else {
                single(i64::from(*b))
            }
        }
        SmartRuleValue::Integer { value: v } => single(*v),
        SmartRuleValue::IntegerRange { min, max } => range(*min, *max),
        SmartRuleValue::StarRating { raw_0_100, .. } => single(*raw_0_100),
        SmartRuleValue::StarRatingRange {
            min_raw, max_raw, ..
        } => range(*min_raw, *max_raw),
        SmartRuleValue::RelativeTime {
            amount,
            seconds_per_unit,
            ..
        } => {
            let neg_amount = i64::try_from(*amount).map_or(i64::MIN, |n| -n);
            SmartPlaylistRuleArguments {
                arg_0: SLST_RELATIVE_NOW_SENTINEL,
                arg_1: neg_amount,
                arg_2: *seconds_per_unit,
                arg_3: SLST_RELATIVE_NOW_SENTINEL,
                arg_4: 0,
                arg_5: 1,
                ..SmartPlaylistRuleArguments::default()
            }
        }
        SmartRuleValue::Date {
            apple_timestamp, ..
        } => single(*apple_timestamp),
        SmartRuleValue::DateRange {
            start_apple,
            end_apple,
            ..
        } => range(*start_apple, *end_apple),
        SmartRuleValue::PlaylistRef {
            playlist_persistent_id,
            ..
        } => single(playlist_persistent_id.as_u64().cast_signed()),
        SmartRuleValue::CloudStatus { status } => single(i64::from(status.raw())),
        SmartRuleValue::SuggestionFlag { flag } => single(i64::from(flag.raw())),
        SmartRuleValue::MediaKind { kind } => single(i64::from(kind.raw())),
        SmartRuleValue::LocationKind { kind } => single(kind.raw()),
        SmartRuleValue::Text { .. } | SmartRuleValue::Raw { .. } => {
            SmartPlaylistRuleArguments::default()
        }
    }
}

fn write_opt_str<W: Write>(
    xml: &mut XmlPlistWriter<W>,
    key: &str,
    val: Option<&str>,
) -> io::Result<()> {
    if let Some(s) = val
        && !s.is_empty()
    {
        xml.write_key_string(key, s)?;
    }
    Ok(())
}

fn fourcc_to_u32(fourcc: Option<&str>) -> Option<u32> {
    let bytes = fourcc?.as_bytes();
    let arr: [u8; 4] = bytes.try_into().ok()?;
    let v = u32::from_be_bytes(arr);
    (v != 0).then_some(v)
}

fn timestamp_to_apple_local_epoch_secs(ts: Timestamp, timezone_offset_seconds: i32) -> Option<i64> {
    ts.as_second()
        .checked_add(AppleTimestamp::UNIX_EPOCH_OFFSET)?
        .checked_add(i64::from(timezone_offset_seconds))
}

/// Low-overhead streaming Apple XML 1.0 Property List writer backed by [`quick_xml::Writer`]
/// and [`base64`], matching native iTunes indentation and single-line
/// `<key>...</key><value>...</value>` formatting.
struct XmlPlistWriter<W: Write> {
    writer: QuickXmlWriter<W>,
    depth: usize,
}

impl<W: Write> XmlPlistWriter<W> {
    fn new(writer: W) -> Self {
        Self {
            writer: QuickXmlWriter::new(writer),
            depth: 0,
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        self.writer.get_mut().flush()
    }

    fn write_header(&mut self) -> io::Result<()> {
        self.writer
            .write_event(XmlEvent::Decl(BytesDecl::new("1.0", Some("UTF-8"), None)))?;
        self.write_newline()?;
        self.writer
            .write_event(XmlEvent::DocType(BytesText::from_escaped(PLIST_DOCTYPE)))?;
        self.write_newline()?;
        let mut plist = BytesStart::new("plist");
        plist.push_attribute(("version", "1.0"));
        self.writer.write_event(XmlEvent::Start(plist))?;
        self.write_newline()
    }

    fn write_footer(&mut self) -> io::Result<()> {
        self.writer.write_event(XmlEvent::End(BytesEnd::new("plist")))?;
        self.write_newline()
    }

    fn write_newline(&mut self) -> io::Result<()> {
        self.writer.get_mut().write_all(b"\n")
    }

    fn write_indent(&mut self) -> io::Result<()> {
        for _ in 0..self.depth {
            self.writer.get_mut().write_all(b"\t")?;
        }
        Ok(())
    }

    fn write_key_element(&mut self, key: &str) -> io::Result<()> {
        let clean = strip_xml10_control_chars(key);
        self.writer
            .create_element("key")
            .write_text_content(BytesText::new(&clean))?;
        Ok(())
    }

    fn open_dict(&mut self) -> io::Result<()> {
        self.write_indent()?;
        self.writer.write_event(XmlEvent::Start(BytesStart::new("dict")))?;
        self.write_newline()?;
        self.depth += 1;
        Ok(())
    }

    fn close_dict(&mut self) -> io::Result<()> {
        self.depth = self.depth.saturating_sub(1);
        self.write_indent()?;
        self.writer.write_event(XmlEvent::End(BytesEnd::new("dict")))?;
        self.write_newline()
    }

    fn open_array(&mut self) -> io::Result<()> {
        self.write_indent()?;
        self.writer.write_event(XmlEvent::Start(BytesStart::new("array")))?;
        self.write_newline()?;
        self.depth += 1;
        Ok(())
    }

    fn close_array(&mut self) -> io::Result<()> {
        self.depth = self.depth.saturating_sub(1);
        self.write_indent()?;
        self.writer.write_event(XmlEvent::End(BytesEnd::new("array")))?;
        self.write_newline()
    }

    fn write_key_line(&mut self, key: &str) -> io::Result<()> {
        self.write_indent()?;
        self.write_key_element(key)?;
        self.write_newline()
    }

    fn write_key_string(&mut self, key: &str, value: &str) -> io::Result<()> {
        self.write_indent()?;
        self.write_key_element(key)?;
        let clean = strip_xml10_control_chars(value);
        self.writer
            .create_element("string")
            .write_text_content(BytesText::new(&clean))?;
        self.write_newline()
    }

    fn write_key_int(&mut self, key: &str, value: i64) -> io::Result<()> {
        self.write_indent()?;
        self.write_key_element(key)?;
        let formatted = value.to_string();
        self.writer
            .create_element("integer")
            .write_text_content(BytesText::from_escaped(&formatted))?;
        self.write_newline()
    }

    fn write_key_bool(&mut self, key: &str, value: bool) -> io::Result<()> {
        self.write_indent()?;
        self.write_key_element(key)?;
        let tag = if value { "true" } else { "false" };
        self.writer.create_element(tag).write_empty()?;
        self.write_newline()
    }

    fn write_key_date(&mut self, key: &str, ts: Timestamp) -> io::Result<()> {
        let dt = jiff::tz::Offset::UTC.to_datetime(ts);
        let formatted = format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
            dt.year(),
            dt.month(),
            dt.day(),
            dt.hour(),
            dt.minute(),
            dt.second(),
        );
        self.write_indent()?;
        self.write_key_element(key)?;
        self.writer
            .create_element("date")
            .write_text_content(BytesText::from_escaped(&formatted))?;
        self.write_newline()
    }

    fn write_key_data(&mut self, key: &str, bytes: &[u8]) -> io::Result<()> {
        self.write_key_line(key)?;
        self.write_indent()?;
        self.writer.write_event(XmlEvent::Start(BytesStart::new("data")))?;
        self.write_newline()?;
        // 54 raw bytes per line -> 72 base64 chars per line (matching native iTunes XML).
        for chunk in bytes.chunks(54) {
            self.write_indent()?;
            let encoded = BASE64_STANDARD.encode(chunk);
            self.writer
                .write_event(XmlEvent::Text(BytesText::from_escaped(&encoded)))?;
            self.write_newline()?;
        }
        self.write_indent()?;
        self.writer.write_event(XmlEvent::End(BytesEnd::new("data")))?;
        self.write_newline()
    }
}

/// Strips XML 1.0 illegal control characters (`< 0x20` except TAB, LF, CR) so strict XML parsers
/// never reject corrupt user tag strings. Zero-allocation fast path when no control chars exist.
fn strip_xml10_control_chars(s: &str) -> Cow<'_, str> {
    let is_illegal = |c: char| (c as u32) < 0x20 && !matches!(c, '\t' | '\n' | '\r');
    if !s.chars().any(is_illegal) {
        return Cow::Borrowed(s);
    }
    Cow::Owned(s.chars().filter(|&c| !is_illegal(c)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{
        LibraryMetadata, SmartConjunction, SmartLimitUnit, SmartOperator, SmartPlaylistLimit,
        SmartSelectionMethod, TrackDrmInfo,
    };

    fn sample_rush_tracks(ts: Timestamp, album_pid: PersistentId) -> Vec<Track> {
        vec![
            Track {
                persistent_id: PersistentId::new(0x1111_0000_0000_0001),
                title: Some("Tom Sawyer & Friends <Live>".to_string()),
                artist: Some("Rush".to_string()),
                album: Some("Moving Pictures".to_string()),
                album_artist: Some("Rush".to_string()),
                genre: Some("Progressive Rock".to_string()),
                kind: Some("Purchased AAC audio file".to_string()),
                track_number: 1,
                track_total: 7,
                disc_number: 1,
                disc_total: 1,
                year: 1981,
                bpm: 88,
                duration_ms: Some(274_000),
                file_size: Some(9_500_000),
                bit_rate: Some(256),
                sample_rate: Some(44_100.0),
                file_type_fourcc: Some("M4A ".to_string()),
                star_rating: 100,
                suggestion_flag: SuggestionFlag::Favorite,
                purchased: true,
                // DRM-free purchase with platform=1, version_restrictions=0 -> must NOT emit Protected
                drm: Some(TrackDrmInfo {
                    account_id: None,
                    platform: 1,
                    version_restrictions: 0,
                }),
                play_count: Some(42),
                date_added: Some(ts),
                date_modified: Some(ts),
                date_last_played: Some(ts),
                file_url: Some(
                    "file://localhost/C:/Users/RushFan/Music/Apple%20Music/Media/Music/Rush/Moving%20Pictures/01%20Tom%20Sawyer%20%231.m4a"
                        .to_string(),
                ),
                album_persistent_id: Some(album_pid),
                ..Track::default()
            },
            Track {
                persistent_id: PersistentId::new(0x1111_0000_0000_0002),
                title: Some("Red Barchetta".to_string()),
                artist: Some("Rush".to_string()),
                album: Some("Moving Pictures".to_string()),
                // Unrated on a 100-rated album -> emits Rating=100 + Rating Computed=true
                star_rating: 0,
                // FairPlay protected -> emits Protected=true
                drm: Some(TrackDrmInfo {
                    account_id: Some(123_456),
                    platform: 1,
                    version_restrictions: 0x0701_0100,
                }),
                book_path: Some("/Users/geddy/Music/Rush/02 Red Barchetta [24-96].m4p".to_string()),
                album_persistent_id: Some(album_pid),
                ..Track::default()
            },
            Track {
                persistent_id: PersistentId::new(0x1111_0000_0000_0003),
                title: Some("YYZ".to_string()),
                artist: Some("Rush".to_string()),
                album: Some("Moving Pictures".to_string()),
                is_apple_music_catalog: Some(true),
                content_advisory: ContentRating::Explicit,
                ..Track::default()
            },
        ]
    }

    fn sample_rush_playlists() -> Vec<Playlist> {
        let track_local_pid = PersistentId::new(0x1111_0000_0000_0001);
        let track_unrated_pid = PersistentId::new(0x1111_0000_0000_0002);
        let track_remote_pid = PersistentId::new(0x1111_0000_0000_0003);
        let folder_pid = PersistentId::new(0x2222_0000_0000_0010);
        let child_pid = PersistentId::new(0x2222_0000_0000_0020);
        let smart_pid = PersistentId::new(0x2222_0000_0000_0030);
        let master_pid = PersistentId::new(0x2222_0000_0000_0001);

        vec![
            // Intentionally place child BEFORE parent folder to verify topological sort!
            Playlist {
                persistent_id: child_pid,
                parent_persistent_id: Some(folder_pid),
                name: Some("Rush Live".to_string()),
                track_persistent_ids: vec![
                    track_local_pid,
                    // Dangling ID must be dropped cleanly
                    PersistentId::new(0x9999_9999_9999_9999),
                ],
                ..Playlist::default()
            },
            Playlist {
                persistent_id: master_pid,
                name: Some("####!####".to_string()),
                is_master: true,
                track_persistent_ids: vec![track_local_pid, track_unrated_pid, track_remote_pid],
                ..Playlist::default()
            },
            Playlist {
                persistent_id: folder_pid,
                name: Some("Prog Rock".to_string()),
                is_folder: true,
                // Empty folder -> must omit Playlist Items
                ..Playlist::default()
            },
            Playlist {
                persistent_id: smart_pid,
                name: Some("5-Star Rush".to_string()),
                is_smart: true,
                track_persistent_ids: vec![track_local_pid],
                smart_playlist: Some(SmartPlaylistConfig {
                    live_updating: true,
                    match_rules: true,
                    match_only_checked_items: false,
                    is_genius: false,
                    limit: Some(SmartPlaylistLimit {
                        count: 25,
                        unit: SmartLimitUnit::Items,
                        selection: SmartSelectionMethod::MostOftenPlayed,
                    }),
                    rule_group: Some(SmartRuleGroup {
                        conjunction: SmartConjunction::All,
                        negated: false,
                        rules: vec![SmartRuleNode::Condition(SmartCondition {
                            field: SmartField::Artist,
                            operator: SmartOperator::Contains,
                            comparison_raw: 0x0100_0002,
                            value: SmartRuleValue::Text {
                                text: "Rush".to_string(),
                            },
                            description: String::new(),
                        })],
                    }),
                }),
                ..Playlist::default()
            },
        ]
    }

    fn sample_rush_library() -> Library {
        let ts = "2025-05-01T12:34:56Z".parse::<Timestamp>().unwrap();
        let album_pid = PersistentId::new(0xAAAA_0000_0000_0001);

        let mut lib = Library::default();
        lib.metadata = LibraryMetadata {
            persistent_id: PersistentId::new(0xDEAD_BEEF_CAFE_BABE),
            app_version: "1.7.3.57".to_string(),
            date_modified: Some(ts),
            timezone_offset_seconds: -10_800,
            media_folder_uri: Some(
                "file://localhost/C:/Users/RushFan/Music/Apple%20Music/Media/".to_string(),
            ),
            media_folder_path: Some("C:\\Users\\RushFan\\Music\\Apple Music\\Media".to_string()),
            ..LibraryMetadata::default()
        };
        lib.albums = vec![Album {
            persistent_id: album_pid,
            title: Some("Moving Pictures".to_string()),
            artist: Some("Rush".to_string()),
            star_rating: 100,
            star_rating_is_computed: true,
            suggestion_flag: SuggestionFlag::Favorite,
            ..Album::default()
        }];
        lib.tracks = sample_rush_tracks(ts, album_pid);
        lib.playlists = sample_rush_playlists();
        lib.rebuild_indexes();
        lib
    }

    #[test]
    fn exported_xml_parses_with_plist_and_enforces_consumer_invariants() {
        let lib = sample_rush_library();
        let mut buf = Vec::new();
        lib.write_itunes_xml(&mut buf, &ItunesXmlOptions::default()).unwrap();
        let xml_str = String::from_utf8(buf).unwrap();

        // 1. Valid Apple XML plist according to `plist` crate.
        let val = plist::Value::from_reader_xml(xml_str.as_bytes()).unwrap();
        let root = val.as_dictionary().unwrap();
        assert_eq!(root.get("Major Version").and_then(plist::Value::as_unsigned_integer), Some(1));
        assert_eq!(
            root.get("Library Persistent ID").and_then(plist::Value::as_string),
            Some("DEADBEEFCAFEBABE")
        );

        // 2. Ordering invariants (Mixxx & Slimserver).
        let tracks_pos = xml_str.find("<key>Tracks</key>").unwrap();
        let playlists_pos = xml_str.find("<key>Playlists</key>").unwrap();
        assert!(tracks_pos < playlists_pos);

        // Parent folder "Prog Rock" must appear BEFORE its child "Rush Live".
        let folder_pos = xml_str.find("<key>Name</key><string>Prog Rock</string>").unwrap();
        let child_pos = xml_str.find("<key>Name</key><string>Rush Live</string>").unwrap();
        assert!(folder_pos < child_pos);

        // Master playlist maps internal "####!####" -> "Library" and Visible=false.
        assert!(xml_str.contains("<key>Name</key><string>Library</string>"));
        assert!(xml_str.contains("<key>Master</key><true/>"));
        assert!(xml_str.contains("<key>Visible</key><false/>"));

        // 3. Track semantics: no <false/> in Tracks section, Rating Computed & Protected rules.
        let tracks_slice = &xml_str[tracks_pos..playlists_pos];
        assert!(!tracks_slice.contains("<false/>"));

        let tracks_dict = root.get("Tracks").and_then(plist::Value::as_dictionary).unwrap();
        assert_eq!(tracks_dict.len(), 3);

        let t1 = tracks_dict.get("1").and_then(plist::Value::as_dictionary).unwrap();
        assert_eq!(
            t1.get("Name").and_then(plist::Value::as_string),
            Some("Tom Sawyer & Friends <Live>")
        );
        assert_eq!(t1.get("Rating").and_then(plist::Value::as_unsigned_integer), Some(100));
        assert!(!t1.contains_key("Rating Computed"));
        assert!(!t1.contains_key("Protected")); // DRM-free purchase!
        assert_eq!(t1.get("Purchased").and_then(plist::Value::as_boolean), Some(true));
        assert_eq!(t1.get("Track Type").and_then(plist::Value::as_string), Some("File"));
        // Play Date is Apple local epoch (UTC + UNIX_EPOCH_OFFSET + timezone_offset_seconds)
        let ts = "2025-05-01T12:34:56Z".parse::<Timestamp>().unwrap();
        let expected_play_date =
            u64::try_from(ts.as_second() + AppleTimestamp::UNIX_EPOCH_OFFSET - 10_800).unwrap();
        assert_eq!(
            t1.get("Play Date").and_then(plist::Value::as_unsigned_integer),
            Some(expected_play_date)
        );

        let t2 = tracks_dict.get("2").and_then(plist::Value::as_dictionary).unwrap();
        assert_eq!(t2.get("Rating").and_then(plist::Value::as_unsigned_integer), Some(100));
        assert_eq!(t2.get("Rating Computed").and_then(plist::Value::as_boolean), Some(true));
        assert_eq!(t2.get("Protected").and_then(plist::Value::as_boolean), Some(true));
        assert_eq!(
            t2.get("Location").and_then(plist::Value::as_string),
            Some("file://localhost/Users/geddy/Music/Rush/02%20Red%20Barchetta%20%5B24-96%5D.m4p")
        );

        let t3 = tracks_dict.get("3").and_then(plist::Value::as_dictionary).unwrap();
        assert_eq!(t3.get("Track Type").and_then(plist::Value::as_string), Some("Remote"));
        assert!(!t3.contains_key("Location"));
        assert_eq!(t3.get("Explicit").and_then(plist::Value::as_boolean), Some(true));

        // 4. Playlist semantics: empty folder omits Playlist Items, dangling ID dropped, Smart Info BE.
        let playlists = root.get("Playlists").and_then(plist::Value::as_array).unwrap();
        assert_eq!(playlists.len(), 4);
        let prog = playlists[0].as_dictionary().unwrap();
        assert_eq!(prog.get("Name").and_then(plist::Value::as_string), Some("Prog Rock"));
        assert_eq!(prog.get("Folder").and_then(plist::Value::as_boolean), Some(true));
        assert!(!prog.contains_key("Playlist Items"));

        let child = playlists[1].as_dictionary().unwrap();
        assert_eq!(child.get("Name").and_then(plist::Value::as_string), Some("Rush Live"));
        let child_items = child.get("Playlist Items").and_then(plist::Value::as_array).unwrap();
        assert_eq!(child_items.len(), 1); // dangling ID dropped

        let smart = playlists[3].as_dictionary().unwrap();
        let smart_info = smart.get("Smart Info").and_then(plist::Value::as_data).unwrap();
        assert_eq!(smart_info.len(), 112);
        assert_eq!(&smart_info[4..8], &0x19u32.to_be_bytes()); // MostOftenPlayed BE u32
        assert_eq!(&smart_info[8..12], &25u32.to_be_bytes()); // limit_count BE u32
        assert_eq!(&smart_info[16..20], &7u32.to_be_bytes());
        let smart_crit = smart.get("Smart Criteria").and_then(plist::Value::as_data).unwrap();
        assert_eq!(&smart_crit[..4], b"SLst");
        let parsed_slst: SlstSection =
            binrw::BinRead::read_be(&mut Cursor::new(smart_crit)).unwrap();
        assert_eq!(parsed_slst.rules.len(), 1);
        assert_eq!(parsed_slst.rules[0].child.decode_text().as_deref(), Some("Rush"));
    }

    #[test]
    fn location_rewrite_media_root_and_rebase_and_exclude_remote() {
        let lib = sample_rush_library();

        // MediaRoot rewrite + exclude remote tracks
        let opts = ItunesXmlOptions {
            location_rewrite: ItunesXmlLocationRewrite::MediaRoot(PathBuf::from("/srv/music")),
            include_remote_tracks: false,
            ..ItunesXmlOptions::default()
        };
        let mut buf = Vec::new();
        lib.write_itunes_xml(&mut buf, &opts).unwrap();
        let val = plist::Value::from_reader_xml(buf.as_slice()).unwrap();
        let root = val.as_dictionary().unwrap();
        assert_eq!(
            root.get("Music Folder").and_then(plist::Value::as_string),
            Some("file://localhost/srv/music/")
        );
        let tracks = root.get("Tracks").and_then(plist::Value::as_dictionary).unwrap();
        assert_eq!(tracks.len(), 2); // Remote track excluded
        let t1 = tracks.get("1").and_then(plist::Value::as_dictionary).unwrap();
        assert_eq!(
            t1.get("Location").and_then(plist::Value::as_string),
            Some(
                "file://localhost/srv/music/Music/Rush/Moving%20Pictures/01%20Tom%20Sawyer%20%231.m4a"
            )
        );

        // RebaseRoot rewrite
        let opts_rebase = ItunesXmlOptions {
            location_rewrite: ItunesXmlLocationRewrite::RebaseRoot(PathBuf::from("/mnt/win")),
            ..ItunesXmlOptions::default()
        };
        let mut buf2 = Vec::new();
        lib.write_itunes_xml(&mut buf2, &opts_rebase).unwrap();
        let val2 = plist::Value::from_reader_xml(buf2.as_slice()).unwrap();
        let root2 = val2.as_dictionary().unwrap();
        assert_eq!(
            root2.get("Music Folder").and_then(plist::Value::as_string),
            Some("file://localhost/mnt/win/Users/RushFan/Music/Apple%20Music/Media/")
        );
        let tracks2 = root2.get("Tracks").and_then(plist::Value::as_dictionary).unwrap();
        let t1_rebased = tracks2.get("1").and_then(plist::Value::as_dictionary).unwrap();
        assert_eq!(
            t1_rebased.get("Location").and_then(plist::Value::as_string),
            Some(
                "file://localhost/mnt/win/Users/RushFan/Music/Apple%20Music/Media/Music/Rush/Moving%20Pictures/01%20Tom%20Sawyer%20%231.m4a"
            )
        );
    }

    #[test]
    fn export_itunes_xml_atomic_file_roundtrip() {
        let lib = sample_rush_library();
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("iTunes Music Library.xml");
        lib.export_itunes_xml(&out).unwrap();
        let parsed = plist::Value::from_file(&out).unwrap();
        assert!(parsed.as_dictionary().unwrap().contains_key("Tracks"));
    }

    #[test]
    fn smart_criteria_roundtrips_rule_variants_and_checked_inversion() {
        let group = SmartRuleGroup {
            conjunction: SmartConjunction::All,
            negated: false,
            rules: vec![
                SmartRuleNode::Condition(SmartCondition {
                    field: SmartField::Checked,
                    operator: SmartOperator::Is,
                    comparison_raw: 0x0000_0001,
                    value: SmartRuleValue::Boolean { value: true },
                    description: String::new(),
                }),
                SmartRuleNode::Condition(SmartCondition {
                    field: SmartField::Rating,
                    operator: SmartOperator::GreaterThan,
                    comparison_raw: 0x0000_0010,
                    value: SmartRuleValue::StarRating {
                        stars: 4,
                        raw_0_100: 80,
                    },
                    description: String::new(),
                }),
                SmartRuleNode::Condition(SmartCondition {
                    field: SmartField::Year,
                    operator: SmartOperator::InRange,
                    comparison_raw: 0x0000_0100,
                    value: SmartRuleValue::IntegerRange {
                        min: 1974,
                        max: 1981,
                    },
                    description: String::new(),
                }),
                SmartRuleNode::Group(SmartRuleGroup {
                    conjunction: SmartConjunction::Any,
                    negated: false,
                    rules: vec![SmartRuleNode::Condition(SmartCondition {
                        field: SmartField::Playlist,
                        operator: SmartOperator::Is,
                        comparison_raw: 0x0000_0001,
                        value: SmartRuleValue::PlaylistRef {
                            playlist_persistent_id: PersistentId::new(0x2222_0000_0000_0020),
                            playlist_name: Some("Rush Live".to_string()),
                        },
                        description: String::new(),
                    })],
                }),
            ],
        };

        let bytes = encode_smart_criteria_slst(&group).unwrap();
        let parsed: SlstSection = binrw::BinRead::read_be(&mut Cursor::new(&bytes)).unwrap();
        assert_eq!(parsed.rules.len(), 4);
        // SmartField::Checked(true) encodes wire integer 0 (not-disabled) on disk.
        assert!(matches!(
            parsed.rules[0].child,
            SmartRuleChild::Arguments(ref args) if args.arg_0 == 0
        ));
        assert!(matches!(
            parsed.rules[1].child,
            SmartRuleChild::Arguments(ref args) if args.arg_0 == 80
        ));
        assert!(matches!(
            parsed.rules[2].child,
            SmartRuleChild::Arguments(ref args) if args.arg_0 == 1974 && args.arg_3 == 1981
        ));
        assert_eq!(parsed.rules[3].is_nested_rule_group, 0x0100_0000);
        assert!(matches!(parsed.rules[3].child, SmartRuleChild::Nested(_)));
    }

    #[test]
    fn edge_cases_control_chars_unplayed_url_and_folder_cycles() {
        let mut lib = Library::default();
        lib.metadata.persistent_id = PersistentId::new(0x1234_5678_9ABC_DEF0);
        let p1 = PersistentId::new(0x3000_0000_0000_0001);
        let p2 = PersistentId::new(0x3000_0000_0000_0002);
        lib.tracks = vec![
            Track {
                persistent_id: PersistentId::new(0x1000_0000_0000_0001),
                title: Some("Limelight\x00\x07\x1B Live\t!".to_string()),
                media_type: MediaKind::Podcast,
                file_url: Some("https://example.com/rush/limelight.mp3".to_string()),
                has_been_played: false,
                play_count: Some(0),
                ..Track::default()
            },
            Track {
                persistent_id: PersistentId::new(0x1000_0000_0000_0002),
                title: Some("Subdivisions".to_string()),
                media_type: MediaKind::Music,
                has_been_played: false,
                play_count: Some(0),
                ..Track::default()
            },
        ];
        // Deliberate parent cycle p1 <-> p2 must terminate cleanly and emit both.
        lib.playlists = vec![
            Playlist {
                persistent_id: p1,
                parent_persistent_id: Some(p2),
                name: Some("Cycle A".to_string()),
                is_folder: true,
                ..Playlist::default()
            },
            Playlist {
                persistent_id: p2,
                parent_persistent_id: Some(p1),
                name: Some("Cycle B".to_string()),
                is_folder: true,
                ..Playlist::default()
            },
        ];
        lib.rebuild_indexes();

        let opts = ItunesXmlOptions {
            include_smart_data: false,
            ..ItunesXmlOptions::default()
        };
        let mut buf = Vec::new();
        lib.write_itunes_xml(&mut buf, &opts).unwrap();
        let val = plist::Value::from_reader_xml(buf.as_slice()).unwrap();
        let root = val.as_dictionary().unwrap();
        let tracks = root.get("Tracks").and_then(plist::Value::as_dictionary).unwrap();

        let t1 = tracks.get("1").and_then(plist::Value::as_dictionary).unwrap();
        assert_eq!(t1.get("Name").and_then(plist::Value::as_string), Some("Limelight Live\t!"));
        assert_eq!(t1.get("Track Type").and_then(plist::Value::as_string), Some("URL"));
        assert_eq!(t1.get("Podcast").and_then(plist::Value::as_boolean), Some(true));
        assert_eq!(t1.get("Unplayed").and_then(plist::Value::as_boolean), Some(true));

        let t2 = tracks.get("2").and_then(plist::Value::as_dictionary).unwrap();
        // Music track with 0 plays must NOT emit Unplayed
        assert!(!t2.contains_key("Unplayed"));

        let playlists = root.get("Playlists").and_then(plist::Value::as_array).unwrap();
        assert_eq!(playlists.len(), 2);
    }
}
