use binrw::binrw;

use super::boma::{BomaSection, visit_bomas};
use super::timestamp::AppleTimestamp;
use super::unknown::{
    Unknown, UnknownContext, UnknownEntity, UnknownSection, UnknownVisitor, VisitUnknowns,
    read_unknown_tail, visit_unknowns,
};
use super::{read_bounded_vec, read_item_bomas};
use crate::PersistentId;

/// Album list master header (`lama`, typically 48 bytes).
#[binrw]
#[brw(little, magic = b"lama")]
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct AlbumListHeader {
    /// Offset 4: Header size in bytes (typically 48, minimum 12).
    pub header_size: u32,
    /// Offset 8: Number of `iama` album subsections that follow.
    pub album_count: u32,
    /// Offset 12..48: Unknown / zero padding.
    #[br(parse_with = read_unknown_tail, args(header_size, 12, "lama"))]
    pub unk_12_end: Unknown<Vec<u8>>,
}

impl VisitUnknowns for AlbumListHeader {
    fn visit_unknowns<V: UnknownVisitor>(&self, ctx: UnknownContext, visitor: &mut V) {
        visit_unknowns!(
            visitor,
            ctx.with_section(UnknownSection::AlbumList),
            [(tail: self.unk_12_end, 12)]
        );
    }
}

/// Complete album list section (`lama`) with all album items (`iama`).
#[binrw]
#[brw(little)]
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct AlbumListSection {
    /// The `lama` list header.
    pub header: AlbumListHeader,
    /// All `iama` album records in the library.
    #[br(parse_with = read_bounded_vec, args(header.album_count, 104, "lama.albums"))]
    pub albums: Vec<AlbumItem>,
}

impl VisitUnknowns for AlbumListSection {
    fn visit_unknowns<V: UnknownVisitor>(&self, ctx: UnknownContext, visitor: &mut V) {
        let list_ctx = ctx
            .with_section(UnknownSection::AlbumList)
            .with_entity(UnknownEntity::Library)
            .with_subcontext(None);
        self.header.visit_unknowns(list_ctx, visitor);
        for album in &self.albums {
            album.visit_unknowns(list_ctx, visitor);
        }
    }
}

/// Album item header (`iama`, 140 bytes in modern Apple Music, 104 in Catalina).
#[binrw]
#[brw(little, magic = b"iama")]
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct AlbumItemHeader {
    /// Offset 4: Header size in bytes (typically 140).
    pub header_size: u32,
    /// Offset 8: Total size of this `iama` + its `boma` children.
    pub total_size: u32,
    /// Offset 12: Number of `boma` children.
    pub boma_count: u32,
    /// Offset 16..24: Album Persistent ID.
    pub album_persistent_id: u64,
    /// Offset 24: Container kind discriminator (`2` on Apple Music albums and Apple TV movie containers, `4` on Apple TV show season containers carrying `boma 0x012F` series title).
    pub unk_24: Unknown<u8>,
    /// Offset 25: Compilation flag (1 = album is a compilation of songs by various artists, 0 = single artist).
    pub is_compilation: u8,
    /// Offset 26: Album playlist-only flag (`0` = visible in main library with at least one non-`playlist_only` track, matching Apple Data Export `Albums.json` `Visible == true` on `4,794/4,795`; `1` = referenced only by `playlist_only` tracks, `first_track_persistent_id == 0`).
    pub playlist_only: u8,
    /// Offset 27: Unknown byte (typically `1`).
    pub unk_27: Unknown<u8>,
    /// Offset 28..32: `AMPLibraryAgent` library domain ID (`1` = Apple Music, `2` = Apple TV).
    pub library_domain: u32,
    /// Offset 32..40: Persistent ID of the first track in the album (or `0`; when non-zero, `100%` are visible main-library albums with locally downloaded tracks, whereas cloud-only and some downloaded main-library albums store `0`).
    pub first_track_persistent_id: u64,
    /// Offset 40: Star rating (0..=100 in steps of 20).
    pub star_rating: u8,
    /// Offset 41: Star rating inheritance (0x01 = direct user rating, 0x20 = computed from tracks).
    pub star_rating_inheritance: u8,
    /// Offset 42..44: Suggestion/like flag (`0` = neutral/undefined, `1` = none/cleared, `2` = favorite, `3` = suggest less; `0x0100` bit = pending cloud sync dirty bit, set in cloud-synced libraries and clear in local-only libraries).
    pub suggestion_flag: u16,
    /// Offset 44..48: TV show season number on Apple TV season containers (`0` on Apple Music albums and movies).
    pub season_number: u32,
    /// Offset 48..64: Unknown 16 bytes (all zeros).
    pub unk_48_64: Unknown<[u8; 16]>,
    /// Offset 64..72: Secondary Album Persistent ID (often matches `album_persistent_id` if imported from iTunes, or 0).
    pub album_persistent_id_2: u64,
    /// Offset 72..85: Unknown 13 bytes (all zeros across observed libraries).
    pub unk_72_85: Unknown<[u8; 13]>,
    /// Offset 85: Catalog album genre presence flag (`2` iff `boma 0x0136` catalog album genre is present, `0` otherwise; verified 100% across `2024`–`2026` libraries and sign-out/in).
    pub catalog_genre_flag: u8,
    /// Offset 86..96: Unknown 10 bytes (all zeros across observed libraries).
    pub unk_86_96: Unknown<[u8; 10]>,
    /// Offset 96..100: Suggestion flag modified date (UTC Apple timestamp; matches Apple Data Export `Favorite Album - Date` to the exact second on `38/38` favorited albums and updates on `NEUTRAL`/`None` transitions).
    pub date_suggestion_flag_modified: AppleTimestamp,
    /// Offset 100..104: Most recent last-played date of any track in the album (Apple timestamp).
    pub date_last_played: AppleTimestamp,
    /// Offset 104..112: 64-bit Apple Music Store Album ID (`plID` atom, present when `header_size >= 112`).
    #[br(if(header_size >= 112))]
    pub apple_music_store_album_id: Option<u64>,
    /// Offset 112..120: Repeated 64-bit Apple Music Store Album ID (`plID` atom, present when `header_size >= 120`).
    #[br(if(header_size >= 120))]
    pub apple_music_store_album_id_2: Option<u64>,
    /// Offset 120..124: Cloud sync timestamp (UTC Apple timestamp, or 2 on local-only albums; present when `header_size >= 124`).
    #[br(if(header_size >= 124))]
    pub date_cloud_synced: Option<AppleTimestamp>,
    /// Offset 124..128: Album release date (UTC Apple timestamp; present when `header_size >= 128`).
    #[br(if(header_size >= 128))]
    pub date_released: Option<AppleTimestamp>,
    /// Offset 128..136: Unknown 8 bytes (present when `header_size >= 136`; bytes `128..132` hold a future `AppleTimestamp` — observed `2027-02-01T02:00:00Z`, matching the `02:00Z` local-DST-midnight convention of `TrackNumerics::unk_116_cloud_timestamp` — on select catalog albums in format `23.1`, with `132..136` zero; absent from `Apple Music Library Activity.json` and `Albums.json`, indicating catalog-side metadata rather than a user iCloud transaction).
    #[br(if(header_size >= 136))]
    pub unk_128_136: Option<Unknown<[u8; 8]>>,
    /// Offset 136..140: Apple Music catalog album release/edition type (`0` = none/local, `1` = Standard Album, `3` = Bonus/Deluxe/Expanded Edition, `4` = EP, `5` = Single; present when `header_size >= 140`).
    #[br(if(header_size >= 140))]
    pub catalog_album_type: Option<u32>,
    /// Remaining bytes up to `header_size` beyond 140 (e.g. `140..156`).
    #[br(parse_with = read_unknown_tail, args(header_size, AlbumItemHeader::tail_start_offset(header_size), "iama"))]
    pub unk_tail: Unknown<Vec<u8>>,
}

impl AlbumItemHeader {
    /// Returns the minimum byte offset at which `unk_tail` begins for a given `header_size`.
    #[must_use]
    pub(crate) const fn tail_start_offset(header_size: u32) -> u32 {
        if header_size >= 140 {
            140
        } else if header_size >= 136 {
            136
        } else if header_size >= 128 {
            128
        } else if header_size >= 124 {
            124
        } else if header_size >= 120 {
            120
        } else if header_size >= 112 {
            112
        } else {
            104
        }
    }

    /// Returns the total byte length serialized by this header based on its populated optional fields and `unk_tail`.
    #[must_use]
    pub(crate) fn expected_header_size(&self) -> u64 {
        104u64
            .saturating_add(if self.apple_music_store_album_id.is_some() {
                8
            } else {
                0
            })
            .saturating_add(if self.apple_music_store_album_id_2.is_some() {
                8
            } else {
                0
            })
            .saturating_add(if self.date_cloud_synced.is_some() {
                4
            } else {
                0
            })
            .saturating_add(if self.date_released.is_some() { 4 } else { 0 })
            .saturating_add(if self.unk_128_136.is_some() { 8 } else { 0 })
            .saturating_add(if self.catalog_album_type.is_some() {
                4
            } else {
                0
            })
            .saturating_add(u64::try_from(self.unk_tail.len()).unwrap_or(u64::MAX))
    }
}

impl VisitUnknowns for AlbumItemHeader {
    fn visit_unknowns<V: UnknownVisitor>(&self, ctx: UnknownContext, visitor: &mut V) {
        let tail_start = usize::try_from(Self::tail_start_offset(self.header_size)).unwrap_or(104);
        visit_unknowns!(
            visitor,
            ctx.with_section(UnknownSection::AlbumItem),
            [
                (self.unk_24, 24),
                (self.unk_27, 27),
                (self.unk_48_64, 48),
                (self.unk_72_85, 72),
                (self.unk_86_96, 86),
                (?self.unk_128_136, 128),
                (tail: self.unk_tail, tail_start),
            ]
        );
    }
}

/// Complete album item section (`iama` header + `boma` children).
#[binrw]
#[brw(little)]
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct AlbumItem {
    /// The `iama` album header.
    pub header: AlbumItemHeader,
    /// Metadata `boma` children attached to this album.
    #[br(parse_with = read_item_bomas, args(header.header_size, header.total_size, header.boma_count, "iama", "iama.bomas"))]
    pub bomas: Vec<BomaSection>,
}

impl VisitUnknowns for AlbumItem {
    fn visit_unknowns<V: UnknownVisitor>(&self, ctx: UnknownContext, visitor: &mut V) {
        let item_ctx = ctx
            .with_section(UnknownSection::AlbumItem)
            .with_entity(UnknownEntity::Album(PersistentId(self.header.album_persistent_id)))
            .with_subcontext(None);
        self.header.visit_unknowns(item_ctx, visitor);
        visit_bomas(&self.bomas, UnknownSection::IamaBoma, item_ctx, visitor);
    }
}
