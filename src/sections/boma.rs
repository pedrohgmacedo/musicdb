//! `boma` (Binary Object / Metadata Container) section and payload structures.

use std::fmt;
use std::io::{Cursor, Read, Seek, Write};

use binrw::{BinRead, BinResult, BinWrite, Endian};

use super::playlist::{
    CompactPlaylistTrackItem, PlaylistTrackItem, SlstSection, SmartPlaylistOptions,
};
use super::remaining_stream_bytes;
use super::track::{TrackNumerics, TrackPlaysSkips, VideoInfo};
use super::unknown::{
    TailBytes, Unknown, UnknownContext, UnknownSection, UnknownSubcontext, UnknownVisitor,
    VisitUnknowns, visit_unknowns,
};
use crate::error::MusicDbError;

/// `boma` (Binary Object / Metadata Container) section.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct BomaSection {
    /// Offset 4: Header size in bytes (always 20 = `0x14`, minimum 16).
    pub header_size: u32,
    /// Offset 8: Total size in bytes of this `boma` (header + payload).
    pub total_size: u32,
    /// Offset 12: Subtype identifier (`0x0001`, `0x0002`, `0x00CE`, etc.).
    pub subtype: u32,
    /// Offset 16..`header_size`: Remaining header bytes (4 bytes `16..20` when `header_size == 20`),
    /// stored inline without heap allocation up to 16 bytes.
    pub unk_16_end: Unknown<TailBytes>,
    /// Parsed payload of length `total_size - header_size`.
    pub payload: BomaPayload,
}

pub(crate) fn visit_bomas<V: UnknownVisitor>(
    bomas: &[BomaSection],
    boma_section: UnknownSection,
    parent_ctx: UnknownContext,
    visitor: &mut V,
) {
    for (index, boma) in bomas.iter().enumerate() {
        let subcontext = match &boma.payload {
            BomaPayload::TrackNumerics(n) => UnknownSubcontext::TrackNumerics {
                boma_index: index,
                subrecord_kind: n.subrecord_kind,
            },
            _ => UnknownSubcontext::Boma {
                index,
                subtype: boma.subtype,
            },
        };
        boma.visit_unknowns(
            parent_ctx
                .with_section(boma_section)
                .with_subcontext(Some(subcontext)),
            visitor,
        );
    }
}

impl VisitUnknowns for BomaSection {
    fn visit_unknowns<V: UnknownVisitor>(&self, ctx: UnknownContext, visitor: &mut V) {
        let boma_ctx = ctx.with_section(ctx.section.boma_child());
        visit_unknowns!(visitor, boma_ctx, [(tail: self.unk_16_end, 16)]);
        match &self.payload {
            BomaPayload::TrackNumerics(n) => n.visit_unknowns(boma_ctx, visitor),
            BomaPayload::TrackPlaysSkips(p) => p.visit_unknowns(boma_ctx, visitor),
            BomaPayload::VideoInfo(v) => v.visit_unknowns(boma_ctx, visitor),
            BomaPayload::PlaylistItem(ipfa) => ipfa.visit_unknowns(boma_ctx, visitor),
            BomaPayload::PlaylistItemCompact(ipfa) => ipfa.visit_unknowns(boma_ctx, visitor),
            BomaPayload::SmartPlaylistOptions(opts) => opts.visit_unknowns(boma_ctx, visitor),
            BomaPayload::SmartPlaylistRules(slst) => slst.visit_unknowns(boma_ctx, visitor),
            BomaPayload::StringSection(s) => s.visit_unknowns(boma_ctx, visitor),
            BomaPayload::Unknown { raw_bytes } => {
                visitor.visit_unhandled_boma(boma_ctx, self.subtype, raw_bytes);
            }
            BomaPayload::RawStringUtf8 { .. }
            | BomaPayload::RawStringUtf16Le { .. }
            | BomaPayload::Book { .. }
            | BomaPayload::BinaryPlist { .. } => {}
        }
    }
}

/// Structured string payload inside a `boma` container.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct BomaStringSection {
    /// Offset 0..4: String encoding (`1` = UTF-16LE, `2` = UTF-8).
    pub encoding: u32,
    /// Offset 4..8: Byte length of the string starting at offset 16.
    pub string_byte_len: u32,
    /// Offset 8..12: Counter incrementing per parent `boma` subtype.
    pub parent_subtype_counter: u32,
    /// Offset 12..16: Unknown 4 bytes (typically 0).
    pub unk_12: Unknown<u32>,
    /// Exact raw bytes of the string emitted by [`BinWrite`] for 100% lossless round-trip serialization.
    #[cfg_attr(feature = "serde", serde(with = "crate::sections::serde_hex"))]
    pub raw_string_bytes: Vec<u8>,
}

impl BomaStringSection {
    /// Decodes `raw_string_bytes` according to `encoding` (`1` = UTF-16LE, otherwise UTF-8 lossy).
    #[must_use]
    pub fn decode_text(&self) -> String {
        if self.encoding == 1 {
            decode_utf16le(&self.raw_string_bytes)
        } else {
            String::from_utf8_lossy(&self.raw_string_bytes).into_owned()
        }
    }

    /// Consumes this string section and decodes it into a [`String`], reusing `raw_string_bytes`
    /// without copying when `encoding != 1` and the bytes are valid UTF-8.
    pub(crate) fn into_decoded_text(self) -> String {
        if self.encoding == 1 {
            decode_utf16le(&self.raw_string_bytes)
        } else {
            decode_utf8_owned(self.raw_string_bytes)
        }
    }
}

impl VisitUnknowns for BomaStringSection {
    fn visit_unknowns<V: UnknownVisitor>(&self, ctx: UnknownContext, visitor: &mut V) {
        visit_unknowns!(visitor, ctx.with_section(UnknownSection::BomaString), [(self.unk_12, 12)]);
    }
}

/// Payload variants of a `boma` container.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum BomaPayload {
    /// Subtype `0x0001`: Track numeric properties (364 bytes).
    TrackNumerics(Box<TrackNumerics>),
    /// Subtype `0x0017`: Track play and skip statistics (52 bytes).
    TrackPlaysSkips(TrackPlaysSkips),
    /// Subtype `0x0024`: Video resolution and codec info (84 bytes).
    VideoInfo(Box<VideoInfo>),
    /// Subtype `0x00CE`: Playlist track reference (`ipfa`, 68 bytes; used for all playlists in format <= 22 and for the Master Library playlist `####!####` in format >= 24.1).
    PlaylistItem(PlaylistTrackItem),
    /// Subtype `0x00DA`: Compact playlist track reference (`IPfa`, 32 bytes; used for all playlists in format 23.1 and for all non-master playlists in format >= 24.1).
    PlaylistItemCompact(CompactPlaylistTrackItem),
    /// Subtype `0x00CA`: Smart playlist options (112 bytes).
    SmartPlaylistOptions(Box<SmartPlaylistOptions>),
    /// Subtype `0x00C9`: Smart playlist rules list (`SLst`, big-endian).
    SmartPlaylistRules(Box<SlstSection>),
    /// Structured string with 16-byte header (`encoding`, `byte_len`, `counter`, `unk_12`).
    StringSection(BomaStringSection),
    /// Raw UTF-8 string without 16-byte string header (e.g., XML plists `0x36`, `0x38`, `0xCD`, `0x192`, `0x1FC`).
    RawStringUtf8 {
        /// Exact raw payload bytes emitted by [`BinWrite`].
        #[cfg_attr(feature = "serde", serde(with = "crate::sections::serde_hex"))]
        raw_bytes: Vec<u8>,
    },
    /// Raw UTF-16LE string without 16-byte string header (e.g., `0x1FD`, `0x200` on Windows).
    RawStringUtf16Le {
        /// Exact raw payload bytes emitted by [`BinWrite`].
        #[cfg_attr(feature = "serde", serde(with = "crate::sections::serde_hex"))]
        raw_bytes: Vec<u8>,
    },
    /// macOS `book` (Bookmark / Alias) structure (e.g., `0x0042`, `0x01FC`, `0x01FD`, `0x0200` on macOS).
    Book {
        /// Extracted POSIX filesystem path from TOC key `0x1004` (`kBookmarkPath`), if present (decoded view; ignored by [`BinWrite`]).
        extracted_path: Option<String>,
        /// Decoded UTF-8 string and URL components referenced by the bookmark TOC (`0x0101` / `0x0901`; ignored by [`BinWrite`]).
        components: Vec<String>,
        /// Exact raw bookmark payload bytes emitted by [`BinWrite`].
        #[cfg_attr(feature = "serde", serde(with = "crate::sections::serde_hex"))]
        raw_bytes: Vec<u8>,
    },
    /// Binary property list (`bplist00`) payload (e.g., `0x0135` album motion artwork metadata,
    /// and format >= 23.1 `0x0036`, `0x0038`, `0x00CD`, and `0x0192` cloud metadata plists).
    BinaryPlist {
        /// Exact raw binary plist bytes.
        #[cfg_attr(feature = "serde", serde(with = "crate::sections::serde_hex"))]
        raw_bytes: Vec<u8>,
    },
    /// Unrecognized or raw `boma` payload preserved losslessly.
    Unknown {
        /// Exact raw payload bytes.
        #[cfg_attr(feature = "serde", serde(with = "crate::sections::serde_hex"))]
        raw_bytes: Vec<u8>,
    },
}

impl BomaPayload {
    /// Decodes the string value if this payload holds a string (`StringSection`, `RawStringUtf8`,
    /// `RawStringUtf16Le`, or `Book` with an extracted path).
    #[must_use]
    pub fn decode_text(&self) -> Option<String> {
        match self {
            Self::StringSection(s) => Some(s.decode_text()),
            Self::RawStringUtf8 { raw_bytes } => {
                Some(String::from_utf8_lossy(raw_bytes).into_owned())
            }
            Self::RawStringUtf16Le { raw_bytes } => Some(decode_utf16le(raw_bytes)),
            Self::Book { extracted_path, .. } => extracted_path.clone(),
            _ => None,
        }
    }

    /// Consumes this payload and returns its decoded string, reusing `raw_bytes` where possible.
    pub(crate) fn into_decoded_text(self) -> Option<String> {
        match self {
            Self::StringSection(s) => Some(s.into_decoded_text()),
            Self::RawStringUtf8 { raw_bytes } => Some(decode_utf8_owned(raw_bytes)),
            Self::RawStringUtf16Le { raw_bytes } => Some(decode_utf16le(&raw_bytes)),
            Self::Book { extracted_path, .. } => extracted_path,
            _ => None,
        }
    }
}

impl BomaSection {
    /// Returns the typed [`BomaSubtype`] for this container's `subtype` tag.
    #[must_use]
    pub fn kind(&self) -> BomaSubtype {
        BomaSubtype::from(self.subtype)
    }

    /// Returns the human-readable name of the `boma` subtype.
    #[must_use]
    pub fn subtype_name(&self) -> &'static str {
        self.kind().name()
    }

    /// Decodes the string value if this `boma` holds a string (`StringSection`, `RawStringUtf8`,
    /// `RawStringUtf16Le`, or `Book`).
    #[must_use]
    pub fn decode_text(&self) -> Option<String> {
        self.payload.decode_text()
    }

    /// Consumes this `boma` section and returns its decoded string, reusing owned UTF-8 buffers where possible.
    pub(crate) fn into_string(self) -> Option<String> {
        self.payload.into_decoded_text()
    }
}

/// Wire payload container kind associated with a [`BomaSubtype`].
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum BomaPayloadKind {
    /// Track numeric properties (`TrackNumerics`, fixed 364-byte header + optional tail).
    TrackNumerics,
    /// Track play/skip counters and timestamps (`TrackPlaysSkips`, fixed 52-byte header + optional tail).
    TrackPlaysSkips,
    /// Video resolution and codec metadata (`VideoInfo`, fixed 84-byte header + optional tail).
    VideoInfo,
    /// Smart playlist options (`SmartPlaylistOptions`, fixed 112-byte header + optional tail).
    SmartPlaylistOptions,
    /// Smart playlist rule tree (`SLst`, big-endian magic-tagged container).
    SmartPlaylistRules,
    /// Playlist track reference (`ipfa`, magic-tagged container; all playlists in format <= 22 and the Master Library playlist in format >= 24.1).
    PlaylistItem,
    /// Compact playlist track reference (`IPfa`, magic-tagged container; all playlists in format 23.1 and non-master playlists in format >= 24.1).
    PlaylistItemCompact,
    /// Structured 16-byte-header string payload ([`BomaStringSection`]).
    StringSection,
    /// Structured 16-byte-header string payload carrying an XML plist (`0x001D`).
    StringSectionPlist,
    /// `CFPropertyList` payload (raw UTF-8 XML in <= v22 or `bplist00` binary plist in >= v23.1).
    Plist,
    /// Filesystem path or macOS `book` bookmark alias (`0x0042`, `0x01FC`, `0x01FD`, `0x0200`).
    Path,
    /// Undocumented or opaque raw binary payload preserved losslessly as [`BomaPayload::Unknown`].
    RawUnknown,
}

impl fmt::Display for BomaPayloadKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TrackNumerics => f.write_str("TrackNumerics"),
            Self::TrackPlaysSkips => f.write_str("TrackPlaysSkips"),
            Self::VideoInfo => f.write_str("VideoInfo"),
            Self::SmartPlaylistOptions => f.write_str("SmartPlaylistOptions"),
            Self::SmartPlaylistRules => f.write_str("SmartPlaylistRules"),
            Self::PlaylistItem => f.write_str("PlaylistItem"),
            Self::PlaylistItemCompact => f.write_str("PlaylistItemCompact"),
            Self::StringSection => f.write_str("StringSection"),
            Self::StringSectionPlist => f.write_str("StringSectionPlist"),
            Self::Plist => f.write_str("Plist"),
            Self::Path => f.write_str("Path"),
            Self::RawUnknown => f.write_str("RawUnknown"),
        }
    }
}

macro_rules! define_boma_subtypes {
    (
        $(
            $owner:ident ($owner_enum:ident) {
                $(
                    $(#[$doc:meta])*
                    $code:literal => $variant:ident ($local:ident), $name:literal, $kind:ident,
                )+
            }
        ),+ $(,)?
    ) => {
        /// Wire `subtype` tag for a `boma` metadata container.
        ///
        /// Tags are partitioned in blocks of 100 by parent entity (`1..=83` tracks,
        /// `200..=218` playlists, `300..=310` albums, `400..=403` artists,
        /// `500..=513` library master, `700..=703` & `0x03CC` preferences,
        /// `800..=804` social profiles).
        #[non_exhaustive]
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        #[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
        pub enum BomaSubtype {
            $(
                $(
                    $(#[$doc])*
                    #[doc = ""]
                    #[doc = concat!("Wire tag `", stringify!($code), "` (`", $name, "`).")]
                    $variant,
                )+
            )+
            /// Unrecognized subtype tag.
            Unknown(u32),
        }

        impl BomaSubtype {
            /// Returns the raw 32-bit wire subtype tag.
            #[must_use]
            pub const fn raw(self) -> u32 {
                match self {
                    $( $( Self::$variant => $code, )+ )+
                    Self::Unknown(raw) => raw,
                }
            }

            /// Returns the snake-case field name (`"unknown_boma"` for unknown tags).
            #[must_use]
            pub const fn name(self) -> &'static str {
                match self {
                    $( $( Self::$variant => $name, )+ )+
                    Self::Unknown(_) => "unknown_boma",
                }
            }

            /// Returns the payload container kind for this subtype.
            #[must_use]
            pub const fn payload_kind(self) -> BomaPayloadKind {
                match self {
                    $( $( Self::$variant => BomaPayloadKind::$kind, )+ )+
                    Self::Unknown(_) => BomaPayloadKind::RawUnknown,
                }
            }

            pub(crate) const fn classify(self) -> BomaOwner {
                match self {
                    $( $( Self::$variant => BomaOwner::$owner($owner_enum::$local), )+ )+
                    Self::Unknown(raw) => BomaOwner::Unknown(raw),
                }
            }
        }

        impl From<u32> for BomaSubtype {
            fn from(subtype: u32) -> Self {
                match subtype {
                    $( $( $code => Self::$variant, )+ )+
                    other => Self::Unknown(other),
                }
            }
        }

        impl From<BomaSubtype> for u32 {
            fn from(kind: BomaSubtype) -> Self {
                kind.raw()
            }
        }

        impl fmt::Display for BomaSubtype {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                match self {
                    Self::Unknown(raw) => write!(f, "unknown_boma(0x{raw:04X})"),
                    known => f.write_str(known.name()),
                }
            }
        }

        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub(crate) enum BomaOwner {
            $( $owner($owner_enum), )+
            Unknown(u32),
        }

        $(
            #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
            pub(crate) enum $owner_enum {
                $(
                    $(#[$doc])*
                    $local,
                )+
            }
        )+
    };
}

define_boma_subtypes! {
    Track(TrackBoma) {
        /// Track numeric properties (364 bytes).
        0x0001 => TrackNumerics (Numerics), "track_numerics", TrackNumerics,
        /// Track title.
        0x0002 => Title (Title), "title", StringSection,
        /// Track album name.
        0x0003 => Album (Album), "album", StringSection,
        /// Track artist name.
        0x0004 => Artist (Artist), "artist", StringSection,
        /// Track genre.
        0x0005 => Genre (Genre), "genre", StringSection,
        /// Localized media kind description.
        0x0006 => Kind (Kind), "kind", StringSection,
        /// Equalizer preset identifier/name.
        0x0007 => Equalizer (Equalizer), "equalizer", StringSection,
        /// Track comments.
        0x0008 => Comments (Comments), "comments", StringSection,
        /// Track file or stream URL.
        0x000B => FileUrl (FileUrl), "file_url", StringSection,
        /// Track composer.
        0x000C => Composer (Composer), "composer", StringSection,
        /// Track grouping.
        0x000E => Grouping (Grouping), "grouping", StringSection,
        /// Extended text metadata.
        0x0010 => ExtendedText10 (ExtendedText10), "extended_text_10", StringSection,
        /// Short episode or track description.
        0x0012 => EpisodeDescription (EpisodeDescription), "episode_description", StringSection,
        /// Extended text metadata.
        0x0013 => ExtendedText13 (ExtendedText13), "extended_text_13", StringSection,
        /// Long episode synopsis.
        0x0016 => EpisodeSynopsis (EpisodeSynopsis), "episode_synopsis", StringSection,
        /// Track play/skip counters and timestamps (52 bytes).
        0x0017 => TrackPlaysSkips (PlaysSkips), "track_plays_skips", TrackPlaysSkips,
        /// TV show / series title.
        0x0018 => SeriesTitle (SeriesTitle), "series_title", StringSection,
        /// Episode number string.
        0x0019 => EpisodeNumber (EpisodeNumber), "episode_number", StringSection,
        /// Track album artist.
        0x001B => AlbumArtist (AlbumArtist), "album_artist", StringSection,
        /// Content rating descriptor string.
        0x001C => ContentRatingStr (ContentRatingStr), "content_rating_str", StringSection,
        /// Asset info XML plist (`iTunMOVI` atom wrapped in `BomaStringSection`).
        0x001D => PlistAssetInfo (PlistAssetInfo), "plist_asset_info", StringSectionPlist,
        /// Sort title.
        0x001E => SortTitle (SortTitle), "sort_title", StringSection,
        /// Sort album.
        0x001F => SortAlbum (SortAlbum), "sort_album", StringSection,
        /// Sort artist.
        0x0020 => SortArtist (SortArtist), "sort_artist", StringSection,
        /// Sort album artist.
        0x0021 => SortAlbumArtist (SortAlbumArtist), "sort_album_artist", StringSection,
        /// Sort composer.
        0x0022 => SortComposer (SortComposer), "sort_composer", StringSection,
        /// Video resolution and codec metadata (84 bytes).
        0x0024 => VideoInfo (VideoInfo), "video_info", VideoInfo,
        /// International Standard Recording Code (ISRC).
        0x002B => Isrc (Isrc), "isrc", StringSection,
        /// Copyright notice.
        0x002E => Copyright (Copyright), "copyright", StringSection,
        /// Series synopsis.
        0x0033 => SeriesSynopsis (SeriesSynopsis), "series_synopsis", StringSection,
        /// iTunes Store flavor descriptor.
        0x0034 => ItunesStoreFlavor (ItunesStoreFlavor), "itunes_store_flavor", StringSection,
        /// Track cloud artwork/lyrics/metadata or Apple TV `upp-key` plist.
        0x0036 => PlistArtwork (PlistArtwork), "plist_artwork", Plist,
        /// Track cloud redownload parameters or Apple TV HLS/FairPlay download metadata plist.
        0x0038 => PlistRedownloadParams (PlistRedownloadParams), "plist_redownload_params", Plist,
        /// Store purchaser Apple ID email.
        0x003B => PurchaserEmail (PurchaserEmail), "purchaser_email", StringSection,
        /// Store purchaser display name.
        0x003C => PurchaserName (PurchaserName), "purchaser_name", StringSection,
        /// Classical work name.
        0x003F => WorkName (WorkName), "work_name", StringSection,
        /// Classical movement name.
        0x0040 => MovementName (MovementName), "movement_name", StringSection,
        /// macOS `book` security-scoped bookmark path.
        0x0042 => BookPath (BookPath), "book_path", Path,
        /// Legacy filesystem path string.
        0x0043 => LegacyFilePath (LegacyFilePath), "legacy_file_path", StringSection,
        /// Sort TV show name.
        0x0053 => SortShow (SortShow), "sort_show", StringSection,
    },
    Playlist(PlaylistBoma) {
        /// Playlist display name.
        0x00C8 => PlaylistName (Name), "playlist_name", StringSection,
        /// Smart playlist rule tree (`SLst`).
        0x00C9 => SmartPlaylistRules (SmartRules), "smart_playlist_rules", SmartPlaylistRules,
        /// Smart playlist options (112 bytes).
        0x00CA => SmartPlaylistOptions (SmartOptions), "smart_playlist_options", SmartPlaylistOptions,
        /// Playlist cloud metadata and cover artwork recipe plist.
        0x00CD => PlistCoverArtworkRecipe (PlistCoverArtworkRecipe), "plist_cover_artwork_recipe", Plist,
        /// Playlist track item (`ipfa`, all playlists in format <= 22; Master Library playlist in format >= 24.1).
        0x00CE => PlaylistItemIpfa (ItemIpfa), "playlist_item_ipfa", PlaylistItem,
        /// Compact playlist track item (`IPfa`, all playlists in format 23.1; non-master playlists in format >= 24.1).
        0x00DA => PlaylistItemCompact (ItemCompact), "playlist_item_IPfa", PlaylistItemCompact,
    },
    Album(AlbumBoma) {
        /// Album title.
        0x012C => AlbumTitle (Title), "album_title", StringSection,
        /// Album artist.
        0x012D => AlbumArtist12d (Artist12d), "album_artist_12d", StringSection,
        /// Album artist.
        0x012E => AlbumArtist12e (Artist12e), "album_artist_12e", StringSection,
        /// Album/series title.
        0x012F => SeriesTitle12f (SeriesTitle12f), "series_title_12f", StringSection,
        /// Cloud album identifier.
        0x0133 => CloudAlbumId (CloudAlbumId), "cloud_album_id", StringSection,
        /// Album editorial notes.
        0x0134 => AlbumEditorialNotes (EditorialNotes), "album_editorial_notes", StringSection,
        /// Album motion artwork metadata plist.
        0x0135 => PlistAlbumMotionArtwork (PlistMotionArtwork), "plist_album_motion_artwork", Plist,
        /// Catalog album genre.
        0x0136 => CatalogAlbumGenre (CatalogGenre), "catalog_album_genre", StringSection,
    },
    Artist(ArtistBoma) {
        /// Artist display name.
        0x0190 => ArtistName (Name), "artist_name", StringSection,
        /// Artist sort name.
        0x0191 => SortArtistName (SortName), "sort_artist_name", StringSection,
        /// Artist artwork URL plist.
        0x0192 => PlistArtistArtworkUrl (PlistArtworkUrl), "plist_artist_artwork_url", Plist,
        /// Cloud artist identifier.
        0x0193 => CloudArtistId (CloudArtistId), "cloud_artist_id", StringSection,
    },
    LibraryMaster(LibraryMasterBoma) {
        /// Cloud sync session identifier.
        0x01F4 => CloudSyncSessionId (CloudSyncSessionId), "cloud_sync_session_id", StringSection,
        /// Opaque 20-byte library master record.
        0x01F6 => UnknownHex1f6 (UnknownHex1f6), "unknown_hex_1f6", RawUnknown,
        /// Media folder `file://` URI.
        0x01F8 => MediaFolderUri (MediaFolderUri), "media_folder_uri", StringSection,
        /// Imported `.itl` library path or bookmark.
        0x01FC => ImportedItlPath (ImportedItlPath), "imported_itl_path", Path,
        /// Media folder path or bookmark.
        0x01FD => MediaFolderPath1fd (MediaFolderPath1fd), "media_folder_path_1fd", Path,
        /// Cloud library identifier.
        0x01FE => CloudLibraryId (CloudLibraryId), "cloud_library_id", StringSection,
        /// Opaque 44-byte library persistent ID reference (`[0..4]` = `library_domain` `1` Music / `2` TV, `[8..16]` = `library_persistent_id`, `[16..24]` = `library_persistent_id_2`).
        0x01FF => LibraryPersistentIdRef (LibraryPersistentIdRef), "library_persistent_id_ref", RawUnknown,
        /// Media folder path or bookmark.
        0x0200 => MediaFolderPath200 (MediaFolderPath200), "media_folder_path_200", Path,
        /// Library view version vector string.
        0x0201 => LibraryViewVersionVector (LibraryViewVersionVector), "library_view_version_vector", StringSection,
    },
    Preferences(PreferencesBoma) {
        /// Preferences plist block.
        0x02BC => XmlBlock2bc (XmlBlock2bc), "xml_block_2bc", Plist,
        /// Preferences last-played song title.
        0x02BE => AppSongTitle (AppSongTitle), "app_song_title", StringSection,
        /// Preferences last-played song artist.
        0x02BF => AppSongArtist (AppSongArtist), "app_song_artist", StringSection,
        /// Preferences plist block.
        0x03CC => XmlBlock3cc (XmlBlock3cc), "xml_block_3cc", Plist,
    },
    Social(SocialBoma) {
        /// Social profile identifier.
        0x0320 => SocialProfileId (ProfileId), "social_profile_id", StringSection,
        /// Social profile display name.
        0x0321 => SocialProfileName (Name), "social_profile_name", StringSection,
        /// Social profile handle.
        0x0322 => SocialProfileHandle (Handle), "social_profile_handle", StringSection,
        /// Social profile avatar identifier.
        0x0323 => SocialProfileAvatarId (AvatarId), "social_profile_avatar_id", StringSection,
        /// Social profile avatar URL.
        0x0324 => SocialProfileAvatarUrl (AvatarUrl), "social_profile_avatar_url", StringSection,
    },
}

/// Returns the human-readable field name for a known `boma` subtype ID.
#[must_use]
pub fn boma_subtype_name(subtype: u32) -> &'static str {
    BomaSubtype::from(subtype).name()
}

fn read_u32_le(bytes: &[u8], offset: usize) -> Option<u32> {
    let end = offset.checked_add(4)?;
    let slice: [u8; 4] = bytes.get(offset..end)?.try_into().ok()?;
    Some(u32::from_le_bytes(slice))
}

const BOOK_TOC_MAGIC: u32 = 0xFFFF_FFFE;
const BOOK_KEY_PATH: u32 = 0x1004;
const BOOK_TYPE_STRING: u32 = 0x0101;
const BOOK_TYPE_ARRAY: u32 = 0x0601;
const BOOK_TYPE_URL: u32 = 0x0901;
const MAX_BOOK_TOC_COUNT: usize = 64;
const MAX_BOOK_ARRAY_ITEMS: usize = 1024;
const MAX_BOOK_COMPONENTS: usize = 1024;
const MAX_BOOK_DECODED_BYTES: usize = 64 * 1024;
const MAX_BOOK_RECORD_VISITS: usize = 4096;

struct BookParseState {
    path_parts: Option<Vec<String>>,
    components: Vec<String>,
    decoded_bytes: usize,
    record_visits: usize,
}

impl BookParseState {
    const fn new() -> Self {
        Self {
            path_parts: None,
            components: Vec::new(),
            decoded_bytes: 0,
            record_visits: 0,
        }
    }

    const fn is_exhausted(&self) -> bool {
        self.components.len() >= MAX_BOOK_COMPONENTS
            || self.decoded_bytes >= MAX_BOOK_DECODED_BYTES
            || self.record_visits >= MAX_BOOK_RECORD_VISITS
    }

    const fn record_visit(&mut self) -> bool {
        if self.record_visits >= MAX_BOOK_RECORD_VISITS {
            return false;
        }
        self.record_visits += 1;
        true
    }

    fn try_push_bytes(&mut self, raw: &[u8]) -> Option<usize> {
        if self.components.len() >= MAX_BOOK_COMPONENTS {
            return None;
        }
        let end = raw.iter().rposition(|&b| b != 0).map_or(0, |i| i + 1);
        let trimmed = raw.get(..end).unwrap_or_default();
        let remaining = MAX_BOOK_DECODED_BYTES.saturating_sub(self.decoded_bytes);
        if trimmed.is_empty() || trimmed.len() > remaining {
            return None;
        }
        let text = std::str::from_utf8(trimmed).ok()?;
        self.decoded_bytes += text.len();
        let idx = self.components.len();
        self.components.push(text.to_owned());
        Some(idx)
    }
}

fn read_book_record(data_section: &[u8], rel: usize) -> Option<(u32, &[u8])> {
    let len_u32 = read_u32_le(data_section, rel)?;
    let data_type = read_u32_le(data_section, rel.checked_add(4)?)?;
    let len = usize::try_from(len_u32).ok()?;
    let start = rel.checked_add(8)?;
    let end = start.checked_add(len)?;
    let body = data_section.get(start..end)?;
    Some((data_type, body))
}

fn read_book_string_array(data_section: &[u8], body: &[u8], state: &mut BookParseState) {
    for chunk in body.as_chunks::<4>().0.iter().take(MAX_BOOK_ARRAY_ITEMS) {
        if state.is_exhausted() || !state.record_visit() {
            break;
        }
        let Ok(item_rel) = usize::try_from(u32::from_le_bytes(*chunk)) else {
            continue;
        };
        if let Some((item_type, item_body)) = read_book_record(data_section, item_rel)
            && (item_type == BOOK_TYPE_STRING || item_type == BOOK_TYPE_URL)
        {
            let _ = state.try_push_bytes(item_body);
        }
    }
}

fn format_book_path(parts: &[String]) -> Option<String> {
    let cleaned: Vec<&str> = parts
        .iter()
        .map(|s| s.trim_matches('/'))
        .filter(|s| !s.is_empty())
        .collect();
    if cleaned.is_empty() {
        return parts.iter().any(|s| s == "/").then(|| "/".to_owned());
    }
    Some(format!("/{}", cleaned.join("/")))
}

fn parse_book_toc_entries(data_section: &[u8], entries_slice: &[u8], state: &mut BookParseState) {
    for entry in entries_slice.as_chunks::<12>().0 {
        if state.is_exhausted() || !state.record_visit() {
            break;
        }
        let Some(raw_key) = read_u32_le(entry, 0) else {
            continue;
        };
        let key = raw_key & 0x7FFF_FFFF;
        let Some(val_rel) = read_u32_le(entry, 4).and_then(|v| usize::try_from(v).ok()) else {
            continue;
        };
        let Some((data_type, body)) = read_book_record(data_section, val_rel) else {
            continue;
        };
        match data_type {
            BOOK_TYPE_STRING | BOOK_TYPE_URL => {
                if let Some(idx) = state.try_push_bytes(body)
                    && key == BOOK_KEY_PATH
                    && state.path_parts.is_none()
                    && let Some(s) = state.components.get(idx)
                {
                    state.path_parts = Some(vec![s.clone()]);
                }
            }
            BOOK_TYPE_ARRAY => {
                let start = state.components.len();
                read_book_string_array(data_section, body, state);
                if key == BOOK_KEY_PATH
                    && state.path_parts.is_none()
                    && let Some(added) = state.components.get(start..)
                    && !added.is_empty()
                {
                    state.path_parts = Some(added.to_vec());
                }
            }
            // Skip binary CFData (`0x0201`), numbers, dates, booleans, dicts, and unknown types.
            _ => {}
        }
    }
}

fn parse_book_components(payload: &[u8]) -> (Option<String>, Vec<String>) {
    if payload.get(0..4) != Some(b"book") {
        return (None, Vec::new());
    }
    let Some(data_offset) = read_u32_le(payload, 12).and_then(|v| usize::try_from(v).ok()) else {
        return (None, Vec::new());
    };
    if data_offset < 16 {
        return (None, Vec::new());
    }
    let Some(data_section) = payload.get(data_offset..) else {
        return (None, Vec::new());
    };
    let Some(mut toc_rel) = read_u32_le(data_section, 0).and_then(|v| usize::try_from(v).ok())
    else {
        return (None, Vec::new());
    };

    let mut visited_tocs = Vec::new();
    let mut state = BookParseState::new();

    while toc_rel != 0
        && visited_tocs.len() < MAX_BOOK_TOC_COUNT
        && !visited_tocs.contains(&toc_rel)
        && !state.is_exhausted()
    {
        visited_tocs.push(toc_rel);
        let (Some(toc_magic), Some(next_toc_rel), Some(entry_count)) = (
            toc_rel.checked_add(4).and_then(|o| read_u32_le(data_section, o)),
            toc_rel
                .checked_add(12)
                .and_then(|o| read_u32_le(data_section, o))
                .and_then(|v| usize::try_from(v).ok()),
            toc_rel
                .checked_add(16)
                .and_then(|o| read_u32_le(data_section, o))
                .and_then(|v| usize::try_from(v).ok()),
        ) else {
            break;
        };
        if toc_magic != BOOK_TOC_MAGIC {
            break;
        }
        let Some(entries_slice) = toc_rel
            .checked_add(20)
            .and_then(|start| {
                entry_count
                    .checked_mul(12)
                    .and_then(|bytes| start.checked_add(bytes))
                    .map(|end| (start, end))
            })
            .and_then(|(start, end)| data_section.get(start..end))
        else {
            break;
        };

        parse_book_toc_entries(data_section, entries_slice, &mut state);
        toc_rel = next_toc_rel;
    }

    let extracted_path = state.path_parts.and_then(|parts| format_book_path(&parts));
    (extracted_path, state.components)
}

impl BinRead for BomaSection {
    type Args<'a> = ();

    fn read_options<R: Read + Seek>(
        reader: &mut R,
        _endian: Endian,
        _args: Self::Args<'_>,
    ) -> BinResult<Self> {
        let pos = reader.stream_position()?;
        let mut magic = [0u8; 4];
        reader.read_exact(&mut magic)?;
        if &magic != b"boma" {
            return Err(binrw::Error::BadMagic {
                pos,
                found: Box::new(magic),
            });
        }

        let header_size = u32::read_le(reader)?;
        let total_size = u32::read_le(reader)?;
        let subtype = u32::read_le(reader)?;

        let Some(unk_header_len_u32) = header_size.checked_sub(16) else {
            return Err(binrw::Error::Custom {
                pos,
                err: Box::new(MusicDbError::InvalidHeaderSize {
                    section: "boma",
                    header_size,
                    min_size: 16,
                }),
            });
        };

        let Some(payload_len_u32) = total_size.checked_sub(header_size) else {
            return Err(binrw::Error::Custom {
                pos,
                err: Box::new(MusicDbError::InvalidHeaderSize {
                    section: "boma.total_size",
                    header_size,
                    min_size: total_size,
                }),
            });
        };

        let needed = u64::from(unk_header_len_u32).saturating_add(u64::from(payload_len_u32));
        let body_pos = reader.stream_position()?;
        let remaining = remaining_stream_bytes(reader)?;
        if needed > remaining {
            return Err(binrw::Error::Custom {
                pos: body_pos,
                err: Box::new(MusicDbError::TruncatedSection {
                    section: format!("boma(subtype={subtype:#06x})"),
                    offset: body_pos,
                    needed,
                    available: remaining,
                }),
            });
        }

        let unk_header_len =
            usize::try_from(unk_header_len_u32).map_err(|_| binrw::Error::Custom {
                pos: body_pos,
                err: Box::new(MusicDbError::TruncatedSection {
                    section: format!("boma(subtype={subtype:#06x})"),
                    offset: body_pos,
                    needed,
                    available: remaining,
                }),
            })?;
        let payload_len = usize::try_from(payload_len_u32).map_err(|_| binrw::Error::Custom {
            pos: body_pos,
            err: Box::new(MusicDbError::TruncatedSection {
                section: format!("boma(subtype={subtype:#06x})"),
                offset: body_pos,
                needed,
                available: remaining,
            }),
        })?;

        let unk_16_end = TailBytes::read_exact_len(reader, unk_header_len)?;
        let payload = read_boma_payload(reader, subtype, payload_len)?;

        Ok(Self {
            header_size,
            total_size,
            subtype,
            unk_16_end: Unknown::new(unk_16_end),
            payload,
        })
    }
}

fn read_boma_payload<R: Read + Seek>(
    reader: &mut R,
    subtype: u32,
    payload_len: usize,
) -> BinResult<BomaPayload> {
    let payload_pos = reader.stream_position()?;
    let kind = BomaSubtype::from(subtype);

    // Dispatch strictly on the explicit `boma.subtype` wire tag rather than globally sniffing bytes.
    match kind.payload_kind() {
        // Fixed-header structured subtypes (zero Vec allocation for standard sizes; forward-compatible
        // trailing bytes preserved in `unk_tail`).
        BomaPayloadKind::TrackNumerics if payload_len >= 364 => {
            let mut val = TrackNumerics::read_le(reader)?;
            if let Some(tail_len) = payload_len.checked_sub(364)
                && tail_len > 0
            {
                val.unk_tail = Unknown::new(TailBytes::read_exact_len(reader, tail_len)?);
            }
            Ok(BomaPayload::TrackNumerics(Box::new(val)))
        }
        BomaPayloadKind::TrackPlaysSkips if payload_len >= 52 => {
            let mut val = TrackPlaysSkips::read_le(reader)?;
            if let Some(tail_len) = payload_len.checked_sub(52)
                && tail_len > 0
            {
                val.unk_tail = Unknown::new(TailBytes::read_exact_len(reader, tail_len)?);
            }
            Ok(BomaPayload::TrackPlaysSkips(val))
        }
        BomaPayloadKind::VideoInfo if payload_len >= 84 => {
            let mut val = VideoInfo::read_le(reader)?;
            if let Some(tail_len) = payload_len.checked_sub(84)
                && tail_len > 0
            {
                val.unk_tail = Unknown::new(TailBytes::read_exact_len(reader, tail_len)?);
            }
            Ok(BomaPayload::VideoInfo(Box::new(val)))
        }
        BomaPayloadKind::SmartPlaylistOptions if payload_len >= 112 => {
            let mut val = SmartPlaylistOptions::read_le(reader)?;
            if let Some(tail_len) = payload_len.checked_sub(112)
                && tail_len > 0
            {
                val.unk_tail = Unknown::new(TailBytes::read_exact_len(reader, tail_len)?);
            }
            Ok(BomaPayload::SmartPlaylistOptions(Box::new(val)))
        }
        // Magic-tagged structured subtypes (`SLst`, `ipfa`, `IPfa`).
        BomaPayloadKind::SmartPlaylistRules
        | BomaPayloadKind::PlaylistItem
        | BomaPayloadKind::PlaylistItemCompact => {
            read_magic_structured_boma(reader, kind, payload_len, payload_pos)
        }
        // Known 16-byte-header structured string subtypes (including `0x001D` XML plist string).
        BomaPayloadKind::StringSection | BomaPayloadKind::StringSectionPlist => {
            read_boma_string_section(reader, payload_len)
        }
        // Known CFPropertyList subtypes (XML UTF-8 in <= v22, `bplist00` binary plist in >= v23.1).
        BomaPayloadKind::Plist => read_boma_plist_payload(reader, payload_len),
        // Known path / macOS bookmark subtypes (macOS `book` vs Windows raw UTF-8 / UTF-16LE).
        BomaPayloadKind::Path => read_boma_path_payload(reader, kind, payload_len),
        // Undersized structured payloads, documented raw-binary subtypes (`0x01F6`, `0x01FF`),
        // and unknown future subtypes: preserve losslessly without sniffing payload bytes.
        BomaPayloadKind::TrackNumerics
        | BomaPayloadKind::TrackPlaysSkips
        | BomaPayloadKind::VideoInfo
        | BomaPayloadKind::SmartPlaylistOptions
        | BomaPayloadKind::RawUnknown => read_boma_unknown(reader, payload_len),
    }
}

fn read_boma_unknown<R: Read>(reader: &mut R, payload_len: usize) -> BinResult<BomaPayload> {
    let mut raw_bytes = vec![0u8; payload_len];
    reader.read_exact(&mut raw_bytes)?;
    Ok(BomaPayload::Unknown { raw_bytes })
}

fn read_magic_structured_boma<R: Read>(
    reader: &mut R,
    kind: BomaSubtype,
    payload_len: usize,
    payload_pos: u64,
) -> BinResult<BomaPayload> {
    const STACK_IPFA_CAP: usize = 128;

    // Fast path: small stack-buffered `ipfa` (68 B) / `IPfa` (32 B) playlist items (zero Vec alloc).
    if matches!(kind, BomaSubtype::PlaylistItemIpfa if (52..=STACK_IPFA_CAP).contains(&payload_len))
        || matches!(kind, BomaSubtype::PlaylistItemCompact if (24..=STACK_IPFA_CAP).contains(&payload_len))
    {
        let mut stack_buf = [0u8; STACK_IPFA_CAP];
        if let Some(slice) = stack_buf.get_mut(..payload_len) {
            reader.read_exact(slice)?;
            if let Some(structured) = parse_structured_boma_payload(kind, slice, payload_pos)? {
                return Ok(structured);
            }
            return Ok(BomaPayload::Unknown {
                raw_bytes: slice.to_vec(),
            });
        }
    }

    let mut payload_bytes = vec![0u8; payload_len];
    reader.read_exact(&mut payload_bytes)?;
    if let Some(structured) = parse_structured_boma_payload(kind, &payload_bytes, payload_pos)? {
        return Ok(structured);
    }
    Ok(BomaPayload::Unknown {
        raw_bytes: payload_bytes,
    })
}

fn parse_boma_string_header(bytes: &[u8], payload_len: usize) -> Option<(u32, u32, u32, u32)> {
    let encoding = read_u32_le(bytes, 0)?;
    let string_byte_len = read_u32_le(bytes, 4)?;
    let parent_subtype_counter = read_u32_le(bytes, 8)?;
    let unk_12 = read_u32_le(bytes, 12)?;
    if (encoding == 2 || (encoding == 1 && string_byte_len.is_multiple_of(2)))
        && usize::try_from(string_byte_len).ok().and_then(|n| n.checked_add(16))
            == Some(payload_len)
    {
        Some((encoding, string_byte_len, parent_subtype_counter, unk_12))
    } else {
        None
    }
}

fn build_boma_string_section(
    header: (u32, u32, u32, u32),
    raw_string_bytes: Vec<u8>,
) -> BomaPayload {
    let (encoding, string_byte_len, parent_subtype_counter, unk_12) = header;
    BomaPayload::StringSection(BomaStringSection {
        encoding,
        string_byte_len,
        parent_subtype_counter,
        unk_12: Unknown::new(unk_12),
        raw_string_bytes,
    })
}

fn read_boma_string_section<R: Read>(reader: &mut R, payload_len: usize) -> BinResult<BomaPayload> {
    // Peek the 16-byte `BomaStringSection` header on the stack so `raw_string_bytes` is allocated
    // once and read directly without an intermediate `payload_bytes` copy.
    if payload_len >= 16 {
        let mut head = [0u8; 16];
        reader.read_exact(&mut head)?;
        if let Some(str_header) = parse_boma_string_header(&head, payload_len) {
            let mut raw_string_bytes = vec![0u8; payload_len.saturating_sub(16)];
            reader.read_exact(&mut raw_string_bytes)?;
            return Ok(build_boma_string_section(str_header, raw_string_bytes));
        }

        let mut raw_bytes = vec![0u8; payload_len];
        if let Some(dst_head) = raw_bytes.get_mut(..16) {
            dst_head.copy_from_slice(&head);
        }
        if let Some(dst_tail) = raw_bytes.get_mut(16..) {
            reader.read_exact(dst_tail)?;
        }
        return Ok(BomaPayload::Unknown { raw_bytes });
    }

    read_boma_unknown(reader, payload_len)
}

fn read_boma_plist_payload<R: Read>(reader: &mut R, payload_len: usize) -> BinResult<BomaPayload> {
    let mut payload_bytes = vec![0u8; payload_len];
    reader.read_exact(&mut payload_bytes)?;
    // Scoped CFPropertyList format check: Apple writes either XML UTF-8 (<= v22) or `bplist00` (>= v23.1).
    if payload_bytes.starts_with(b"bplist00") {
        return Ok(BomaPayload::BinaryPlist {
            raw_bytes: payload_bytes,
        });
    }
    Ok(BomaPayload::RawStringUtf8 {
        raw_bytes: payload_bytes,
    })
}

fn read_boma_path_payload<R: Read>(
    reader: &mut R,
    kind: BomaSubtype,
    payload_len: usize,
) -> BinResult<BomaPayload> {
    let mut payload_bytes = vec![0u8; payload_len];
    reader.read_exact(&mut payload_bytes)?;
    // Scoped platform format check: macOS writes `book` bookmark aliases, while Windows writes
    // raw UTF-8 (`0x01FC`) or UTF-16LE (`0x01FD`, `0x0200`) filesystem paths.
    if payload_bytes.len() >= 8 && payload_bytes.get(0..4) == Some(b"book") {
        let (extracted_path, components) = parse_book_components(&payload_bytes);
        return Ok(BomaPayload::Book {
            extracted_path,
            components,
            raw_bytes: payload_bytes,
        });
    }
    match kind {
        BomaSubtype::ImportedItlPath => Ok(BomaPayload::RawStringUtf8 {
            raw_bytes: payload_bytes,
        }),
        BomaSubtype::MediaFolderPath1fd | BomaSubtype::MediaFolderPath200
            if payload_bytes.len().is_multiple_of(2) =>
        {
            Ok(BomaPayload::RawStringUtf16Le {
                raw_bytes: payload_bytes,
            })
        }
        _ => Ok(BomaPayload::Unknown {
            raw_bytes: payload_bytes,
        }),
    }
}

fn parse_structured_boma_payload(
    kind: BomaSubtype,
    payload_bytes: &[u8],
    payload_offset: u64,
) -> BinResult<Option<BomaPayload>> {
    let first_four = payload_bytes.get(0..4);
    let parsed = match kind {
        BomaSubtype::PlaylistItemIpfa
            if payload_bytes.len() >= 52 && first_four == Some(b"ipfa") =>
        {
            let mut cur = Cursor::new(payload_bytes);
            let item = PlaylistTrackItem::read_le(&mut cur)?;
            (usize::try_from(cur.position()).ok() == Some(payload_bytes.len()))
                .then_some(BomaPayload::PlaylistItem(item))
        }
        BomaSubtype::PlaylistItemCompact
            if payload_bytes.len() >= 24 && first_four == Some(b"IPfa") =>
        {
            let mut cur = Cursor::new(payload_bytes);
            let item = CompactPlaylistTrackItem::read_le(&mut cur)?;
            (usize::try_from(cur.position()).ok() == Some(payload_bytes.len()))
                .then_some(BomaPayload::PlaylistItemCompact(item))
        }
        BomaSubtype::SmartPlaylistRules => {
            if payload_bytes.len() < 136 && (payload_bytes.len() < 4 || first_four == Some(b"SLst"))
            {
                return Err(binrw::Error::Custom {
                    pos: payload_offset,
                    err: Box::new(MusicDbError::TruncatedSection {
                        section: "SLst".to_string(),
                        offset: payload_offset,
                        needed: 136,
                        available: u64::try_from(payload_bytes.len()).unwrap_or(u64::MAX),
                    }),
                });
            }
            if first_four == Some(b"SLst") {
                let mut cur = Cursor::new(payload_bytes);
                let slst = SlstSection::read_be(&mut cur)?;
                let consumed = cur.position();
                let expected_len = u64::try_from(payload_bytes.len()).unwrap_or(u64::MAX);
                if consumed != expected_len {
                    return Err(binrw::Error::Custom {
                        pos: payload_offset.saturating_add(consumed),
                        err: Box::new(MusicDbError::SectionBoundaryMismatch {
                            section: "boma(0x00c9:SLst)".to_string(),
                            expected: payload_offset.saturating_add(expected_len),
                            actual: payload_offset.saturating_add(consumed),
                        }),
                    });
                }
                Some(BomaPayload::SmartPlaylistRules(Box::new(slst)))
            } else {
                None
            }
        }
        _ => None,
    };
    Ok(parsed)
}

fn decode_utf8_owned(bytes: Vec<u8>) -> String {
    match String::from_utf8(bytes) {
        Ok(s) => s,
        Err(err) => String::from_utf8_lossy(err.as_bytes()).into_owned(),
    }
}

fn decode_utf16le(bytes: &[u8]) -> String {
    let chunks = bytes.as_chunks::<2>().0;
    let mut out = String::with_capacity(chunks.len());
    // Fast path for ASCII UTF-16LE prefixes (covers the vast majority of music metadata tags).
    let ascii_prefix = chunks.iter().take_while(|&&[lo, hi]| hi == 0 && lo < 0x80).count();
    for &[lo, _] in chunks.get(..ascii_prefix).unwrap_or(&[]) {
        out.push(char::from(lo));
    }
    if let Some(rest) = chunks.get(ascii_prefix..)
        && !rest.is_empty()
    {
        for r in char::decode_utf16(rest.iter().copied().map(u16::from_le_bytes)) {
            out.push(r.unwrap_or(char::REPLACEMENT_CHARACTER));
        }
    }
    out
}

impl BinWrite for BomaSection {
    type Args<'a> = ();

    fn write_options<W: Write + Seek>(
        &self,
        writer: &mut W,
        _endian: Endian,
        _args: Self::Args<'_>,
    ) -> BinResult<()> {
        writer.write_all(b"boma")?;
        self.header_size.write_le(writer)?;
        self.total_size.write_le(writer)?;
        self.subtype.write_le(writer)?;
        writer.write_all(&self.unk_16_end)?;

        match &self.payload {
            BomaPayload::TrackNumerics(n) => n.write_le(writer)?,
            BomaPayload::TrackPlaysSkips(p) => p.write_le(writer)?,
            BomaPayload::VideoInfo(v) => v.write_le(writer)?,
            BomaPayload::PlaylistItem(ipfa) => ipfa.write_le(writer)?,
            BomaPayload::PlaylistItemCompact(ipfa) => ipfa.write_le(writer)?,
            BomaPayload::SmartPlaylistOptions(opts) => opts.write_le(writer)?,
            BomaPayload::SmartPlaylistRules(slst) => slst.write_be(writer)?,
            BomaPayload::StringSection(s) => {
                s.encoding.write_le(writer)?;
                s.string_byte_len.write_le(writer)?;
                s.parent_subtype_counter.write_le(writer)?;
                s.unk_12.write_le(writer)?;
                writer.write_all(&s.raw_string_bytes)?;
            }
            BomaPayload::RawStringUtf8 { raw_bytes, .. }
            | BomaPayload::RawStringUtf16Le { raw_bytes, .. }
            | BomaPayload::Book { raw_bytes, .. }
            | BomaPayload::BinaryPlist { raw_bytes, .. }
            | BomaPayload::Unknown { raw_bytes, .. } => writer.write_all(raw_bytes)?,
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_utf16le_handles_ascii_unicode_and_unpaired_surrogates() {
        let to_utf16le =
            |s: &str| -> Vec<u8> { s.encode_utf16().flat_map(u16::to_le_bytes).collect() };

        assert_eq!(decode_utf16le(&[]), "");
        assert_eq!(decode_utf16le(&to_utf16le("Moving Pictures")), "Moving Pictures");
        assert_eq!(
            decode_utf16le(&to_utf16le("La Villa Strangiato — Rush 🎸")),
            "La Villa Strangiato — Rush 🎸"
        );
        // Unpaired high surrogate (0xD800) followed by 'A'
        let malformed = [0x00, 0xD8, 0x41, 0x00];
        assert_eq!(decode_utf16le(&malformed), "\u{FFFD}A");
    }

    #[test]
    fn format_23_binary_plists_parse_as_binary_plist_and_roundtrip() {
        let mut dict = plist::Dictionary::new();
        dict.insert(
            "artwork-url".to_owned(),
            plist::Value::String("https://example.invalid/rush/moving-pictures.jpg".to_owned()),
        );
        let mut bplist_bytes = Vec::new();
        plist::Value::Dictionary(dict)
            .to_writer_binary(&mut bplist_bytes)
            .expect("encode binary plist");
        assert!(bplist_bytes.starts_with(b"bplist00"));

        let wrap_boma = |subtype: u32, payload: &[u8]| -> Vec<u8> {
            let total_size = u32::try_from(20 + payload.len()).expect("total_size");
            let mut buf = Vec::with_capacity(20 + payload.len());
            buf.extend_from_slice(b"boma");
            buf.extend_from_slice(&20u32.to_le_bytes());
            buf.extend_from_slice(&total_size.to_le_bytes());
            buf.extend_from_slice(&subtype.to_le_bytes());
            buf.extend_from_slice(&[0u8; 4]);
            buf.extend_from_slice(payload);
            buf
        };

        for subtype in [0x0036, 0x0038, 0x00CD, 0x0192] {
            let raw = wrap_boma(subtype, &bplist_bytes);
            let parsed = BomaSection::read_le(&mut Cursor::new(&raw)).expect("parse boma");
            assert_eq!(parsed.subtype, subtype);
            assert_eq!(parsed.kind(), BomaSubtype::from(subtype));
            assert!(
                matches!(
                    &parsed.payload,
                    BomaPayload::BinaryPlist { raw_bytes } if raw_bytes == &bplist_bytes
                ),
                "subtype {subtype:#06x} with bplist00 payload should parse as BinaryPlist, got {:?}",
                parsed.payload
            );
            let mut out = Cursor::new(Vec::new());
            parsed.write_le(&mut out).expect("write boma");
            assert_eq!(out.into_inner(), raw);
        }

        // Legacy XML plist on 0x0036 must still parse as RawStringUtf8.
        let xml =
            b"<?xml version=\"1.0\" encoding=\"UTF-8\"?><plist version=\"1.0\"><dict/></plist>";
        let raw_xml = wrap_boma(0x0036, xml);
        let parsed_xml = BomaSection::read_le(&mut Cursor::new(&raw_xml)).expect("parse xml boma");
        assert!(matches!(parsed_xml.payload, BomaPayload::RawStringUtf8 { .. }));
    }

    #[test]
    fn odd_length_utf16le_header_is_not_parsed_as_string_section() {
        let mut payload = Vec::new();
        payload.extend_from_slice(&1u32.to_le_bytes()); // encoding = 1 (UTF-16LE)
        payload.extend_from_slice(&5u32.to_le_bytes()); // odd byte length (invalid UTF-16LE)
        payload.extend_from_slice(&0u32.to_le_bytes());
        payload.extend_from_slice(&0u32.to_le_bytes());
        payload.extend_from_slice(b"Rush!");

        let total_size = u32::try_from(20 + payload.len()).expect("total_size");
        let mut raw = Vec::with_capacity(20 + payload.len());
        raw.extend_from_slice(b"boma");
        raw.extend_from_slice(&20u32.to_le_bytes());
        raw.extend_from_slice(&total_size.to_le_bytes());
        raw.extend_from_slice(&0x0002u32.to_le_bytes()); // known string subtype (title)
        raw.extend_from_slice(&[0u8; 4]);
        raw.extend_from_slice(&payload);

        let parsed = BomaSection::read_le(&mut Cursor::new(&raw)).expect("parse boma");
        assert!(matches!(parsed.payload, BomaPayload::Unknown { .. }));
        let mut out = Cursor::new(Vec::new());
        parsed.write_le(&mut out).expect("round-trip boma");
        assert_eq!(out.into_inner(), raw);
    }

    #[test]
    fn unknown_boma_subtype_is_never_sniffed_as_string_plist_or_book() {
        let wrap_unknown = |payload: &[u8]| -> Vec<u8> {
            let total_size = u32::try_from(20 + payload.len()).expect("total_size");
            let mut raw = Vec::with_capacity(20 + payload.len());
            raw.extend_from_slice(b"boma");
            raw.extend_from_slice(&20u32.to_le_bytes());
            raw.extend_from_slice(&total_size.to_le_bytes());
            raw.extend_from_slice(&0x0099u32.to_le_bytes()); // unknown subtype
            raw.extend_from_slice(&[0u8; 4]);
            raw.extend_from_slice(payload);
            raw
        };

        // 1. Mimics a valid UTF-16LE BomaStringSection header (`encoding = 1, len = 8`)
        let mut fake_str = Vec::new();
        fake_str.extend_from_slice(&1u32.to_le_bytes());
        fake_str.extend_from_slice(&8u32.to_le_bytes());
        fake_str.extend_from_slice(&0u32.to_le_bytes());
        fake_str.extend_from_slice(&0u32.to_le_bytes());
        fake_str.extend_from_slice(b"R\0u\0s\0h\0");

        // 2. Mimics a binary plist prefix (`bplist00...`)
        let fake_bplist = b"bplist00\x00\x00\x00\x00".to_vec();

        // 3. Mimics a macOS `book` bookmark prefix (`book...`)
        let fake_book = b"book\x00\x00\x00\x00\x00\x00\x00\x00".to_vec();

        for payload in [fake_str, fake_bplist, fake_book] {
            let raw = wrap_unknown(&payload);
            let parsed = BomaSection::read_le(&mut Cursor::new(&raw)).expect("parse unknown boma");
            assert_eq!(parsed.subtype, 0x0099);
            assert_eq!(parsed.kind(), BomaSubtype::Unknown(0x0099));
            assert!(
                matches!(
                    &parsed.payload,
                    BomaPayload::Unknown { raw_bytes } if raw_bytes == &payload
                ),
                "unknown subtype must not be globally sniffed; got {:?}",
                parsed.payload
            );
            let mut out = Cursor::new(Vec::new());
            parsed.write_le(&mut out).expect("round-trip unknown boma");
            assert_eq!(out.into_inner(), raw);
        }
    }

    fn append_book_record(data: &mut Vec<u8>, data_type: u32, payload: &[u8]) -> u32 {
        let rel = u32::try_from(data.len()).expect("rel fits u32");
        let len = u32::try_from(payload.len()).expect("len fits u32");
        data.extend_from_slice(&len.to_le_bytes());
        data.extend_from_slice(&data_type.to_le_bytes());
        data.extend_from_slice(payload);
        let pad = (4 - (payload.len() % 4)) % 4;
        data.resize(data.len() + pad, 0);
        rel
    }

    fn build_synthetic_rush_bookmark() -> Vec<u8> {
        let mut data = Vec::new();
        // Reserve 4 bytes at data_offset+0 for first_toc_rel
        data.extend_from_slice(&0u32.to_le_bytes());

        let off_users = append_book_record(&mut data, 0x0101, b"Users");
        let off_geddy = append_book_record(&mut data, 0x0101, b"geddy");
        // Stored once in data pool and referenced twice by the 0x1004 path array!
        let off_music = append_book_record(&mut data, 0x0101, b"Music");
        let off_rush = append_book_record(&mut data, 0x0101, b"Rush");
        let off_uuid_dir =
            append_book_record(&mut data, 0x0101, b"12345678-1234-1234-1234-1234567890ab");
        let off_song = append_book_record(&mut data, 0x0101, b"01 Tom Sawyer.m4a");
        let off_vol_name = append_book_record(&mut data, 0x0101, b"Macintosh HD");
        let off_vol_url = append_book_record(&mut data, 0x0901, b"file:///");
        let off_bin_blob =
            append_book_record(&mut data, 0x0201, &[0xFF, 0xFE, 0x80, 0x81, 0x00, 0x42]);

        let mut path_array_bytes = Vec::new();
        for off in [
            off_users,
            off_geddy,
            off_music,
            off_music,
            off_rush,
            off_uuid_dir,
            off_song,
        ] {
            path_array_bytes.extend_from_slice(&off.to_le_bytes());
        }
        let off_path_array = append_book_record(&mut data, 0x0601, &path_array_bytes);

        let toc_rel = u32::try_from(data.len()).expect("toc_rel fits u32");
        data[0..4].copy_from_slice(&toc_rel.to_le_bytes());

        let entries: &[(u32, u32)] = &[
            (0x1004, off_path_array),
            (0x2005, off_vol_url),
            (0x2010, off_vol_name),
            (0xF020, off_bin_blob),
        ];
        let toc_size = u32::try_from(12 + entries.len() * 12).expect("toc_size");
        data.extend_from_slice(&toc_size.to_le_bytes());
        data.extend_from_slice(&0xFFFF_FFFEu32.to_le_bytes()); // TOC magic
        data.extend_from_slice(&1u32.to_le_bytes()); // toc_id
        data.extend_from_slice(&0u32.to_le_bytes()); // next_toc_rel = 0
        data.extend_from_slice(&u32::try_from(entries.len()).unwrap().to_le_bytes());
        for &(key, val_rel) in entries {
            data.extend_from_slice(&key.to_le_bytes());
            data.extend_from_slice(&val_rel.to_le_bytes());
            data.extend_from_slice(&0u32.to_le_bytes());
        }

        let header_size = 48usize;
        let total_len = u32::try_from(header_size + data.len()).expect("total_len");
        let mut blob = vec![0u8; header_size];
        blob[0..4].copy_from_slice(b"book");
        blob[4..8].copy_from_slice(&total_len.to_le_bytes());
        blob[8..12].copy_from_slice(&0x1004_0000u32.to_le_bytes());
        blob[12..16].copy_from_slice(&u32::try_from(header_size).unwrap().to_le_bytes());
        blob.extend_from_slice(&data);
        blob
    }

    #[test]
    fn book_toc_parser_extracts_path_with_deduped_components_and_uuid_folder() {
        let blob = build_synthetic_rush_bookmark();
        let total_size = u32::try_from(20 + blob.len()).expect("total_size");
        let mut raw = Vec::with_capacity(20 + blob.len());
        raw.extend_from_slice(b"boma");
        raw.extend_from_slice(&20u32.to_le_bytes());
        raw.extend_from_slice(&total_size.to_le_bytes());
        raw.extend_from_slice(&0x0042u32.to_le_bytes());
        raw.extend_from_slice(&[0u8; 4]);
        raw.extend_from_slice(&blob);

        let parsed = BomaSection::read_le(&mut Cursor::new(&raw)).expect("parse book boma");
        let BomaPayload::Book {
            extracted_path,
            components,
            raw_bytes,
        } = &parsed.payload
        else {
            panic!("expected BomaPayload::Book, got {:?}", parsed.payload);
        };
        assert_eq!(
            extracted_path.as_deref(),
            Some(
                "/Users/geddy/Music/Music/Rush/12345678-1234-1234-1234-1234567890ab/01 Tom Sawyer.m4a"
            )
        );
        assert!(
            components.iter().all(|c| !c.contains('\u{FFFD}')),
            "binary 0x0201 CFData must not leak replacement chars into components: {components:?}"
        );
        assert!(
            components.iter().filter(|c| c.as_str() == "Music").count() == 2,
            "deduplicated path component 'Music' should appear twice: {components:?}"
        );
        assert_eq!(raw_bytes, &blob);

        let mut out = Cursor::new(Vec::new());
        parsed.write_le(&mut out).expect("round-trip book boma");
        assert_eq!(out.into_inner(), raw);
    }

    #[test]
    fn book_toc_parser_handles_malformed_and_cyclic_inputs_without_panicking() {
        // 1. Minimal truncated header
        assert_eq!(parse_book_components(b"book\0\0\0\0"), (None, Vec::new()));

        // 2. Out-of-bounds data_offset
        let mut oob_data = vec![0u8; 20];
        oob_data[0..4].copy_from_slice(b"book");
        oob_data[12..16].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(parse_book_components(&oob_data), (None, Vec::new()));

        // 3. Self-referential cyclic TOC with huge entry_count
        let mut cyclic = vec![0u8; 48];
        cyclic[0..4].copy_from_slice(b"book");
        cyclic[12..16].copy_from_slice(&48u32.to_le_bytes());
        cyclic.extend_from_slice(&4u32.to_le_bytes()); // first_toc_rel = 4
        cyclic.extend_from_slice(&12u32.to_le_bytes()); // toc_size
        cyclic.extend_from_slice(&0xFFFF_FFFEu32.to_le_bytes()); // magic
        cyclic.extend_from_slice(&0u32.to_le_bytes()); // toc_id
        cyclic.extend_from_slice(&4u32.to_le_bytes()); // next_toc_rel = 4 (cycle!)
        cyclic.extend_from_slice(&u32::MAX.to_le_bytes()); // absurd entry_count
        assert_eq!(parse_book_components(&cyclic), (None, Vec::new()));
    }

    #[test]
    fn decode_text_reflects_raw_bytes_as_single_source_of_truth() {
        let mut s = BomaStringSection {
            encoding: 1,
            string_byte_len: 10,
            parent_subtype_counter: 1,
            unk_12: Unknown::new(0),
            raw_string_bytes: "Limelight".encode_utf16().flat_map(u16::to_le_bytes).collect(),
        };
        assert_eq!(s.decode_text(), "Limelight");
        s.raw_string_bytes = "YYZ".encode_utf16().flat_map(u16::to_le_bytes).collect();
        s.string_byte_len = 6;
        assert_eq!(s.decode_text(), "YYZ");
        assert_eq!(s.clone().into_decoded_text(), "YYZ");

        let utf8 = BomaPayload::RawStringUtf8 {
            raw_bytes: b"Red Barchetta".to_vec(),
        };
        assert_eq!(utf8.decode_text().as_deref(), Some("Red Barchetta"));
        assert_eq!(utf8.into_decoded_text().as_deref(), Some("Red Barchetta"));

        let utf16 = BomaPayload::RawStringUtf16Le {
            raw_bytes: "Subdivisions".encode_utf16().flat_map(u16::to_le_bytes).collect(),
        };
        assert_eq!(utf16.decode_text().as_deref(), Some("Subdivisions"));
        assert_eq!(utf16.into_decoded_text().as_deref(), Some("Subdivisions"));
    }

    #[test]
    fn extended_text_subtypes_10_and_13_have_named_subtypes() {
        assert_eq!(boma_subtype_name(0x0010), "extended_text_10");
        assert_eq!(boma_subtype_name(0x0013), "extended_text_13");
        assert_eq!(BomaSubtype::from(0x0010), BomaSubtype::ExtendedText10);
        assert_eq!(BomaSubtype::from(0x0013), BomaSubtype::ExtendedText13);
        assert_eq!(BomaSubtype::ExtendedText10.payload_kind(), BomaPayloadKind::StringSection);
        assert_eq!(BomaSubtype::ExtendedText13.payload_kind(), BomaPayloadKind::StringSection);
    }

    fn assert_boma_subtype_case(
        code: u32,
        kind: BomaSubtype,
        name: &str,
        payload_kind: BomaPayloadKind,
        owner: BomaOwner,
    ) {
        assert_eq!(BomaSubtype::from(code), kind);
        assert_eq!(u32::from(kind), code);
        assert_eq!(kind.raw(), code);
        assert_eq!(kind.name(), name);
        assert_eq!(kind.to_string(), name);
        assert_eq!(kind.payload_kind(), payload_kind);
        assert_eq!(kind.classify(), owner);
    }

    #[test]
    fn boma_subtype_roundtrip_track_and_playlist_owners() {
        use BomaOwner as O;
        use BomaPayloadKind as K;
        use BomaSubtype as S;

        assert_boma_subtype_case(
            0x0001,
            S::TrackNumerics,
            "track_numerics",
            K::TrackNumerics,
            O::Track(TrackBoma::Numerics),
        );
        assert_boma_subtype_case(
            0x001D,
            S::PlistAssetInfo,
            "plist_asset_info",
            K::StringSectionPlist,
            O::Track(TrackBoma::PlistAssetInfo),
        );
        assert_boma_subtype_case(
            0x0036,
            S::PlistArtwork,
            "plist_artwork",
            K::Plist,
            O::Track(TrackBoma::PlistArtwork),
        );
        assert_boma_subtype_case(
            0x0042,
            S::BookPath,
            "book_path",
            K::Path,
            O::Track(TrackBoma::BookPath),
        );
        assert_boma_subtype_case(
            0x00DA,
            S::PlaylistItemCompact,
            "playlist_item_IPfa",
            K::PlaylistItemCompact,
            O::Playlist(PlaylistBoma::ItemCompact),
        );
    }

    #[test]
    fn boma_subtype_roundtrip_other_owners_and_unknown() {
        use BomaOwner as O;
        use BomaPayloadKind as K;
        use BomaSubtype as S;

        assert_boma_subtype_case(
            0x0135,
            S::PlistAlbumMotionArtwork,
            "plist_album_motion_artwork",
            K::Plist,
            O::Album(AlbumBoma::PlistMotionArtwork),
        );
        assert_boma_subtype_case(
            0x0192,
            S::PlistArtistArtworkUrl,
            "plist_artist_artwork_url",
            K::Plist,
            O::Artist(ArtistBoma::PlistArtworkUrl),
        );
        assert_boma_subtype_case(
            0x01F6,
            S::UnknownHex1f6,
            "unknown_hex_1f6",
            K::RawUnknown,
            O::LibraryMaster(LibraryMasterBoma::UnknownHex1f6),
        );
        assert_boma_subtype_case(
            0x02BC,
            S::XmlBlock2bc,
            "xml_block_2bc",
            K::Plist,
            O::Preferences(PreferencesBoma::XmlBlock2bc),
        );
        assert_boma_subtype_case(
            0x03CC,
            S::XmlBlock3cc,
            "xml_block_3cc",
            K::Plist,
            O::Preferences(PreferencesBoma::XmlBlock3cc),
        );
        assert_boma_subtype_case(
            0x0324,
            S::SocialProfileAvatarUrl,
            "social_profile_avatar_url",
            K::StringSection,
            O::Social(SocialBoma::AvatarUrl),
        );

        let unk = S::from(0x0999);
        assert_eq!(unk, S::Unknown(0x0999));
        assert_eq!(u32::from(unk), 0x0999);
        assert_eq!(unk.raw(), 0x0999);
        assert_eq!(unk.name(), "unknown_boma");
        assert_eq!(unk.to_string(), "unknown_boma(0x0999)");
        assert_eq!(unk.payload_kind(), K::RawUnknown);
        assert_eq!(unk.classify(), O::Unknown(0x0999));
    }
}
