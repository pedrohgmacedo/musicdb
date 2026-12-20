use std::io::{Cursor, Read, Seek, Write};

use binrw::{BinRead, BinResult, BinWrite, Endian, binrw};

use super::boma::{BomaPayload, BomaSection};
use super::timestamp::AppleTimestamp;
use super::unknown::{
    TailBytes, Unknown, UnknownContext, UnknownEntity, UnknownSection, UnknownSpan,
    UnknownSubcontext, UnknownVisitor, VisitUnknowns, read_unknown_tail, read_unknown_tail_bytes,
    visit_unknowns,
};
use super::{read_bounded_vec, read_item_bomas, remaining_stream_bytes};
use crate::PersistentId;
use crate::error::MusicDbError;
use crate::model::{
    SmartField, SmartLimitUnit, SmartOperator, SmartOperatorFlags, SmartSelectionMethod,
};

/// Playlist list master header (`lPma`, typically 92 bytes).
#[binrw]
#[brw(little, magic = b"lPma")]
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PlaylistListHeader {
    /// Offset 4: Header size in bytes (typically 92, minimum 12).
    pub header_size: u32,
    /// Offset 8: Number of `lpma` playlist subsections that follow.
    pub playlist_count: u32,
    /// Offset 12..92: Unknown / zero padding.
    #[br(parse_with = read_unknown_tail, args(header_size, 12, "lPma"))]
    pub unk_12_end: Unknown<Vec<u8>>,
}

impl VisitUnknowns for PlaylistListHeader {
    fn visit_unknowns<V: UnknownVisitor>(&self, ctx: UnknownContext, visitor: &mut V) {
        visit_unknowns!(
            visitor,
            ctx.with_section(UnknownSection::PlaylistList),
            [(tail: self.unk_12_end, 12)]
        );
    }
}

/// Complete playlist list section (`lPma`) with all playlist items (`lpma`).
#[binrw]
#[brw(little)]
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PlaylistListSection {
    /// The `lPma` list header.
    pub header: PlaylistListHeader,
    /// All `lpma` playlist records in the library.
    #[br(parse_with = read_bounded_vec, args(header.playlist_count, 324, "lPma.playlists"))]
    pub playlists: Vec<PlaylistItem>,
}

impl VisitUnknowns for PlaylistListSection {
    fn visit_unknowns<V: UnknownVisitor>(&self, ctx: UnknownContext, visitor: &mut V) {
        let list_ctx = ctx
            .with_section(UnknownSection::PlaylistList)
            .with_entity(UnknownEntity::Library)
            .with_subcontext(None);
        self.header.visit_unknowns(list_ctx, visitor);
        for playlist in &self.playlists {
            playlist.visit_unknowns(list_ctx, visitor);
        }
    }
}

/// Playlist item header (`lpma`, typically 368 bytes in modern Apple Music, 324 in Catalina).
#[binrw]
#[brw(little, magic = b"lpma")]
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PlaylistItemHeader {
    /// Offset 4: Header size in bytes (typically 368).
    pub header_size: u32,
    /// Offset 8: Total size of this `lpma` + its `boma` children.
    pub total_size: u32,
    /// Offset 12: Number of `boma` subsections.
    pub boma_count: u32,
    /// Offset 16: Number of tracks (`ipfa` / `IPfa` items) in this playlist.
    pub track_count: u32,
    /// Offset 20..22: Unknown 2 bytes.
    pub unk_20_22: Unknown<[u8; 2]>,
    /// Offset 22..26: Playlist creation date (Apple timestamp, local wall-clock seconds).
    pub date_created: AppleTimestamp,
    /// Offset 26..30: Global counter.
    pub global_counter: u32,
    /// Offset 30..38: Playlist Persistent ID.
    pub playlist_persistent_id: u64,
    /// Offset 38..42: `AMPLibraryAgent` library domain ID (`1` = Apple Music, `2` = Apple TV).
    pub library_domain: u32,
    /// Offset 42..44: Unknown 2 bytes (all zeros).
    pub unk_42_44: Unknown<[u8; 2]>,
    /// Offset 44: Flag indicating the special master playlist (`####!####`, 1 = master, 0 = other).
    pub is_master_playlist: u8,
    /// Offset 45: Unknown byte.
    pub unk_45: Unknown<u8>,
    /// Offset 46..48: Legacy folder creation flag (`0x0100` observed on older playlist folders created by legacy iTunes for Windows, `0x0000` on Apple Music for Windows folders and non-folders).
    pub unk_46_smart_flag: Unknown<u16>,
    /// Offset 48: Unknown byte.
    pub unk_48: Unknown<u8>,
    /// Offset 49: Playlist folder flag (`1` = folder, `0` = playlist).
    pub is_folder: u8,
    /// Offset 50..58: Parent Playlist Folder Persistent ID (0 if root).
    pub parent_persistent_id: u64,
    /// Offset 58..70: Unknown 12 bytes.
    pub unk_58_70: Unknown<[u8; 12]>,
    /// Offset 70..78: iCloud Music Library Playlist `sagaId`.
    pub cloud_playlist_saga_id_1: u64,
    /// Offset 78: Unknown byte (`0` across observed libraries).
    pub unk_78: Unknown<u8>,
    /// Offset 79..81: Special / Distinguished Kind (`2` = Movies, `3` = TV Shows, `4` = Music, `7` = Rentals, `19` = Purchases, `26` = Genius, `47` = Music Videos, `48` = Home Videos, `61` = Favourite Songs, `64` = TV & Movies, `65` = Downloaded (Music), `69` = Downloaded (TV), `70` = 4K HDR).
    pub distinguished_kind: u16,
    /// Offset 81: Unknown byte (`0` across observed libraries).
    pub unk_81: Unknown<u8>,
    /// Offset 82..138: Unknown 56 bytes.
    pub unk_82_138: Unknown<[u8; 56]>,
    /// Offset 138..142: Playlist modification date (Apple timestamp, local wall-clock seconds).
    pub date_modified: AppleTimestamp,
    /// Offset 142..174: Unknown 32 bytes.
    pub unk_142_174: Unknown<[u8; 32]>,
    /// Offset 174..178: Playlist play count.
    pub play_count: u32,
    /// Offset 178..182: Playlist true play count.
    pub true_play_count: u32,
    /// Offset 182..186: Playlist last played date (Apple timestamp).
    pub date_last_played: AppleTimestamp,
    /// Offset 186..190: Unknown flags (typically `00 00 00 01` or `01 00 00 01`).
    pub unk_186_flags: Unknown<[u8; 4]>,
    /// Offset 190..192: Ownership / origin flags (`[191] = 1` on locally writable library/user playlists, `0` on subscribed `[0, 0]` and `"Favourite Songs"` `[1, 0]`; `[190] = 1` on cloud-backed user playlists `[1, 1]` and `"Favourite Songs"` `[1, 0]`, `0` on system playlists and offline-only user playlists/folders `[0, 1]`).
    #[cfg_attr(feature = "serde", serde(with = "crate::sections::serde_hex::fixed"))]
    pub ownership_flags: [u8; 2],
    /// Offset 192..196: Unknown u32 (`46` on `"Downloaded"` and `"Loved"`, `6` on `"Music"`, `0` on other playlists; falsified as UI sort column — sorting playlists by Title/Artist leaves `unk_192 == 0` and writes `LibraryPage_View_SortingPrimary` / `SortingReverse` to `preferences/Playlist_<pid>.plist`).
    pub unk_192: Unknown<u32>,
    /// Offset 196..204: iCloud Music Library Playlist `sagaId` repeated.
    pub cloud_playlist_saga_id_2: u64,
    /// Offset 204..212: Signed-in Apple Store account ID (`dsid`, matches `hfma.apple_store_account_id`; 0 on system playlists or signed-out libraries).
    pub apple_store_account_id: u64,
    /// Offset 212: Unknown byte (`0` across observed libraries).
    pub unk_212: Unknown<u8>,
    /// Offset 213: Cloud playlist sync flag mirror (`1` iff `is_cloud_synced == 1`, `0` otherwise; verified 100% statically and dynamically across sign-out/in).
    pub is_cloud_synced_flag: u8,
    /// Offset 214..218: Cloud playlist sync flag (`1` when synced to iCloud Music Library, `0` otherwise).
    pub is_cloud_synced: u32,
    /// Offset 218..222: Low 32-bit copy of iCloud Music Library Playlist `sagaId` (`cloud_playlist_saga_id_1`).
    pub cloud_playlist_saga_id_3: u32,
    /// Offset 222: Cloud shared flag (`1` iff `cloud_share_mode != 0`, i.e., subscribed catalog or publicly shared playlist).
    pub is_cloud_shared: u8,
    /// Offset 223..225: Suggestion/like flag (`0` = neutral/undefined, `1` = none/cleared, `2` = favorite, `3` = suggest less; `0x0100` bit = pending cloud sync dirty bit, set in cloud-synced libraries and clear in local-only libraries).
    pub suggestion_flag: u16,
    /// Offset 225..256: Unknown 31 bytes (bytes `225..232` are always-zero 7-byte alignment padding; offsets `232..256` hold three `u64` server-synced catalog engagement counters on 100% of `SubscribedCatalog` `cloud_share_mode == 2` playlists).
    pub unk_225_256: Unknown<[u8; 31]>,
    /// Offset 256..260: Cloud refresh interval in seconds (7200 = 2 hours on subscribed playlists, 0 on user playlists).
    pub refresh_interval_seconds: u32,
    /// Offset 260: Subscribed external playlist flag (`1` = subscribed Apple Music catalog playlist, `0` = user or system playlist).
    pub is_subscribed_playlist: u8,
    /// Offset 261: Unknown byte (typically `0`).
    pub unk_261: Unknown<u8>,
    /// Offset 262: Checkbox "Show in My Profile and in Search" (1 = checked/public, 0 = unchecked/private).
    pub checkbox_show_in_profile_and_search: u8,
    /// Offset 263..279: Artwork UUID in `artwork.sqlite` (16 bytes).
    #[cfg_attr(feature = "serde", serde(with = "crate::sections::serde_hex::fixed"))]
    pub artwork_uuid: [u8; 16],
    /// Offset 279: Unknown byte.
    pub unk_279: Unknown<u8>,
    /// Offset 280..288: Secondary Playlist Persistent ID.
    pub playlist_persistent_id_2: u64,
    /// Offset 288..296: Unknown 8 bytes (64-bit artwork content hash on macOS; 0 on Windows).
    pub unk_288_296: Unknown<[u8; 8]>,
    /// Offset 296..300: Artwork source kind in `artwork.sqlite` (`item_to_artwork.source_kind`; `60` = local user-selected custom playlist cover, `63` = cloud/catalog/iCloud-synced playlist artwork or cover recipe, `102` = auto-generated track-mosaic (`"version":"0.1"`) or built-in gradient template cover (`"version":"1.0"`, 0-indexed `expressionId`)).
    pub artwork_source_kind: u32,
    /// Offset 300..304: Artwork cache state bitfield matching `itma[328]`, `iAma[100]`, and `isma[52]` (`0` = none, `2` = observed transiently on a smart playlist in a previously-synced library opened while signed out before reverting to `0`, `5` = cached cover-artwork-recipe `loc_type=4`, `8` = cached local custom `source_kind=60`, auto-generated mosaic `source_kind=102`, or catalog URL `loc_type=2` artwork, `10` = pending/unrendered recipe in `artwork.sqlite`).
    pub artwork_cache_state: u32,
    /// Offset 304..308: Cloud playlist modification / publish date (UTC Apple timestamp; matches server `Playlist Items Modified Date` and `Name or Description Modified Date`).
    pub date_cloud_published: AppleTimestamp,
    /// Offset 308..312: Cloud share / visibility mode (`0` = private user playlist, `1` = subscribed personalized playlist e.g. Replay, `2` = subscribed catalog playlist, `4` = public shared user playlist on profile).
    pub cloud_share_mode: u32,
    /// Offset 312..316: Uninitialized 4-byte padding (preserved losslessly for round-tripping).
    pub unk_312: Unknown<u32>,
    /// Offset 316..320: Artwork cache size kind in `artwork.sqlite` (`cache_items.size_kind`; 1 = `_sk1` when artwork is present, 0 otherwise).
    pub artwork_size_kind: u32,
    /// Offset 320..324: Artwork cached image format in `artwork.sqlite` (`cache_items.extension`; 1 = `jpeg`, 2 = `png`, 0 = not cached / pending status 5).
    pub artwork_image_format: u32,
    /// Offset 324..328: Local suggestion-flag modification timestamp (UTC Apple timestamp, present when `header_size >= 328`).
    ///
    /// Stamped locally on every UI suggestion transition (`0 -> 2`, `0 -> 3`, `2 -> 1`, `3 -> 1`).
    /// Unlike `itma`, `iama`, and `iAma` (whose fields match server `Favorite Date` to the exact second), iCloud playlist sync
    /// does not download `Favorite Date - Playlist` into `Library.musicdb`. Whenever a cloud-synced playlist is created locally
    /// with `suggestion_flag != 0` (including `1 = None`, even on playlist folders), Apple Music stamps this field with the
    /// local sync time (matching `date_added` on rebuilt playlists), whereas `suggestion_flag == 0` playlists stay `0` even
    /// across full cloud rebuilds. Legacy pre-2024 migrated playlists that already carried `suggestion_flag != 0` also remain
    /// `0` until transitioned.
    #[br(if(header_size >= 328))]
    pub date_suggestion_flag_modified: Option<AppleTimestamp>,
    /// Offset 328..340: Unknown 12 bytes (present when `header_size >= 368`).
    #[br(if(header_size >= 368))]
    pub unk_328_340: Option<Unknown<[u8; 12]>>,
    /// Offset 340..348: Author Social Profile Persistent ID (foreign key to `isma.profile_persistent_id`, present when `header_size >= 368`).
    #[br(if(header_size >= 368))]
    pub author_social_profile_persistent_id: Option<u64>,
    /// Offset 348..356: Unknown 8 bytes (present when `header_size >= 368`).
    #[br(if(header_size >= 368))]
    pub unk_348_356: Option<Unknown<u64>>,
    /// Offset 356..360: UTC Apple timestamp when this playlist record was added/inserted into this local library database (present when `header_size >= 368`; `0` in Apple Music <= v1.5, sentinel `2` on pre-v1.6 migrated playlists; stamped on both offline playlist creation — including built-in playlists on brand-new offline libraries — and cloud re-sync downloads, and remains unchanged across subsequent edits).
    #[br(if(header_size >= 368))]
    pub date_added: Option<AppleTimestamp>,
    /// Offset 360..368: Unknown 8 bytes (present when `header_size >= 368`).
    #[br(if(header_size >= 368))]
    pub unk_360_368: Option<Unknown<u64>>,
    /// Remaining bytes up to `header_size` beyond 368/328/324.
    #[br(parse_with = read_unknown_tail, args(header_size, PlaylistItemHeader::tail_start_offset(header_size), "lpma"))]
    pub unk_tail: Unknown<Vec<u8>>,
}

impl PlaylistItemHeader {
    /// Returns the minimum byte offset at which `unk_tail` begins for a given `header_size`.
    #[must_use]
    pub(crate) const fn tail_start_offset(header_size: u32) -> u32 {
        if header_size >= 368 {
            368
        } else if header_size >= 328 {
            328
        } else {
            324
        }
    }

    /// Returns the total byte length serialized by this header based on its populated optional fields and `unk_tail`.
    #[must_use]
    pub(crate) fn expected_header_size(&self) -> u64 {
        324u64
            .saturating_add(if self.date_suggestion_flag_modified.is_some() {
                4
            } else {
                0
            })
            .saturating_add(if self.unk_328_340.is_some() { 12 } else { 0 })
            .saturating_add(if self.author_social_profile_persistent_id.is_some() {
                8
            } else {
                0
            })
            .saturating_add(if self.unk_348_356.is_some() { 8 } else { 0 })
            .saturating_add(if self.date_added.is_some() { 4 } else { 0 })
            .saturating_add(if self.unk_360_368.is_some() { 8 } else { 0 })
            .saturating_add(u64::try_from(self.unk_tail.len()).unwrap_or(u64::MAX))
    }
}

impl VisitUnknowns for PlaylistItemHeader {
    fn visit_unknowns<V: UnknownVisitor>(&self, ctx: UnknownContext, visitor: &mut V) {
        let tail_start = usize::try_from(Self::tail_start_offset(self.header_size)).unwrap_or(324);
        visit_unknowns!(
            visitor,
            ctx.with_section(UnknownSection::PlaylistItem),
            [
                (self.unk_20_22, 20),
                (self.unk_42_44, 42),
                (self.unk_45, 45),
                (self.unk_46_smart_flag, 46),
                (self.unk_48, 48),
                (self.unk_58_70, 58),
                (self.unk_78, 78),
                (self.unk_81, 81),
                (self.unk_82_138, 82),
                (self.unk_142_174, 142),
                (self.unk_186_flags, 186),
                (self.unk_192, 192),
                (self.unk_212, 212),
                (self.unk_225_256, 225),
                (self.unk_261, 261),
                (self.unk_279, 279),
                (self.unk_288_296, 288),
                (self.unk_312, 312),
                (?self.unk_328_340, 328),
                (?self.unk_348_356, 348),
                (?self.unk_360_368, 360),
                (tail: self.unk_tail, tail_start),
            ]
        );
    }
}

/// Complete playlist item section (`lpma` header + `boma` children).
#[binrw]
#[brw(little)]
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PlaylistItem {
    /// The `lpma` playlist header.
    pub header: PlaylistItemHeader,
    /// Metadata and track item `boma` children attached to this playlist.
    #[br(parse_with = read_item_bomas, args(header.header_size, header.total_size, header.boma_count, "lpma", "lpma.bomas"))]
    pub bomas: Vec<BomaSection>,
}

impl VisitUnknowns for PlaylistItem {
    fn visit_unknowns<V: UnknownVisitor>(&self, ctx: UnknownContext, visitor: &mut V) {
        let pl_id = PersistentId(self.header.playlist_persistent_id);
        let pl_ctx = ctx
            .with_section(UnknownSection::PlaylistItem)
            .with_entity(UnknownEntity::Playlist(pl_id))
            .with_subcontext(None);
        self.header.visit_unknowns(pl_ctx, visitor);
        for (index, boma) in self.bomas.iter().enumerate() {
            let entity = match &boma.payload {
                BomaPayload::PlaylistItem(ipfa) => UnknownEntity::PlaylistTrack {
                    playlist_id: pl_id,
                    track_id: PersistentId(ipfa.track_persistent_id),
                    item_index: index,
                },
                BomaPayload::PlaylistItemCompact(ipfa) => UnknownEntity::PlaylistTrack {
                    playlist_id: pl_id,
                    track_id: PersistentId(ipfa.track_persistent_id),
                    item_index: index,
                },
                _ => UnknownEntity::Playlist(pl_id),
            };
            let boma_ctx = pl_ctx
                .with_section(UnknownSection::LpmaBoma)
                .with_entity(entity)
                .with_subcontext(Some(UnknownSubcontext::Boma {
                    index,
                    subtype: boma.subtype,
                }));
            boma.visit_unknowns(boma_ctx, visitor);
        }
    }
}

/// Payload of `boma` subtype `0x00CE` (`ipfa` Playlist Track Item, typically 68 bytes).
///
/// Used for every playlist in format <= 22, replaced across all playlists by [`CompactPlaylistTrackItem`]
/// (`0x00DA` / `IPfa`) in format `23.1`, and reinstated specifically for the Master Library playlist
/// (`####!####`, `is_master_playlist == 1`) in format `>= 24.1` while non-master playlists remain `IPfa`.
#[binrw]
#[brw(little, magic = b"ipfa")]
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PlaylistTrackItem {
    /// Offset 4: Section size in bytes (typically 68, minimum 52).
    pub section_size: u32,
    /// Offset 8..12: Global counter.
    pub global_counter: u32,
    /// Offset 12..20: Playlist item (`ipfa`) ID.
    pub item_persistent_id: u64,
    /// Offset 20..28: Track Persistent ID (`itma` reference).
    pub track_persistent_id: u64,
    /// Offset 28..40: Unknown 12 bytes.
    pub unk_28_40: Unknown<[u8; 12]>,
    /// Offset 40..44: Original insertion-time `global_counter` / persistent container item ID (`container_item_id`).
    pub container_item_id: u32,
    /// Offset 44..52: Repeated `item_persistent_id` (100% equal to `item_persistent_id` when non-zero; populated across all items of select playlists such as the master playlist in format `<= 21.1`, not only the last track).
    pub item_persistent_id_2: u64,
    /// Offset 52..`section_size`: Remaining bytes (16 bytes `52..68` when `section_size == 68`),
    /// stored inline without heap allocation up to 16 bytes.
    #[br(parse_with = read_unknown_tail_bytes, args(section_size, 52, "ipfa"))]
    pub unk_52_end: Unknown<TailBytes>,
}

impl VisitUnknowns for PlaylistTrackItem {
    fn visit_unknowns<V: UnknownVisitor>(&self, ctx: UnknownContext, visitor: &mut V) {
        visit_unknowns!(
            visitor,
            ctx.with_section(UnknownSection::PlaylistTrack),
            [(self.unk_28_40, 28), (tail: self.unk_52_end, 52)]
        );
    }
}

/// Payload of `boma` subtype `0x00DA` (`IPfa` Compact Playlist Track Item introduced in format `23.1`, typically 32 bytes).
///
/// Used for every playlist in format `23.1` and for all non-master playlists in format `>= 24.1`
/// (where the Master Library playlist `####!####` uses [`PlaylistTrackItem`] / `0x00CE`).
#[binrw]
#[brw(little, magic = b"IPfa")]
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct CompactPlaylistTrackItem {
    /// Offset 4: Section size in bytes (typically 32, minimum 24).
    pub section_size: u32,
    /// Offset 8..16: Playlist item (`IPfa`) Persistent ID.
    pub item_persistent_id: u64,
    /// Offset 16..24: Track Persistent ID (`itma` reference).
    pub track_persistent_id: u64,
    /// Offset 24..`section_size`: Remaining bytes (8 bytes `24..32` when `section_size == 32`),
    /// stored inline without heap allocation up to 16 bytes.
    #[br(parse_with = read_unknown_tail_bytes, args(section_size, 24, "IPfa"))]
    pub unk_24_end: Unknown<TailBytes>,
}

impl VisitUnknowns for CompactPlaylistTrackItem {
    fn visit_unknowns<V: UnknownVisitor>(&self, ctx: UnknownContext, visitor: &mut V) {
        visit_unknowns!(
            visitor,
            ctx.with_section(UnknownSection::CompactPlaylistTrack),
            [(tail: self.unk_24_end, 24)]
        );
    }
}

/// Payload of `boma` subtype `0x00CA` (Smart Playlist Options, minimum 112 bytes).
#[binrw]
#[brw(little)]
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct SmartPlaylistOptions {
    /// Offset 0: Checkbox "Live updating" (0 or 1).
    pub checkbox_live_updating: u8,
    /// Offset 1: Checkbox "Match [all/any] of the following rules" (0 or 1).
    pub checkbox_enable_matching_rules: u8,
    /// Offset 2: Checkbox "Limit to ..." (0 or 1).
    pub checkbox_enable_limit: u8,
    /// Offset 3: Limit unit (1=minutes, 2=MB, 3=items, 4=hours, 5=GB).
    pub limit_unit: u8,
    /// Offset 4: Selection method for limit (2=random, 5=title, 6=album, 7=artist, 9=genre, 0x15=recently added, 0x19=often played, 0x1a=recently played, 0x1c=rating, 0x7b=recently favorited).
    pub limit_selection_method: u8,
    /// Offset 5..8: Unknown 3 bytes.
    pub unk_5_8: Unknown<[u8; 3]>,
    /// Offset 8..12: Limit count.
    pub limit_count: u32,
    /// Offset 12: Checkbox "Match only checked items" (0 or 1).
    pub checkbox_match_only_checked_items: u8,
    /// Offset 13: Negate limit selection method (0 = highest/most, 1 = lowest/least).
    pub negate_limit_selection_method: u8,
    /// Offset 14: Genius playlist flag (`1` exclusively on `distinguished_kind == 26` Genius playlist, `0` otherwise).
    pub is_genius: u8,
    /// Offset 15: Unknown byte.
    pub unk_15: Unknown<u8>,
    /// Offset 16: Unknown byte (`7` / `0x07` on every non-`"Favourite Songs"` smart playlist and folder — including `limit_selection_method == 0x15` recently added, `0x19` most/least often played, `0x1A` recently played, and `0x1C` highest rating, ruling out a mirror of `limit_selection_method`; `123` / `0x7B` exclusively on `"Favourite Songs"`).
    pub unk_16: Unknown<u8>,
    /// Offset 17..112: Remaining 95 bytes.
    pub unk_17_112: Unknown<[u8; 95]>,
    /// Offset 112..end: Forward-compatible trailing bytes when a `0x00CA` payload exceeds 112 bytes.
    #[br(default)]
    #[cfg_attr(feature = "serde", serde(default))]
    pub unk_tail: Unknown<TailBytes>,
}

impl VisitUnknowns for SmartPlaylistOptions {
    fn visit_unknowns<V: UnknownVisitor>(&self, ctx: UnknownContext, visitor: &mut V) {
        visit_unknowns!(
            visitor,
            ctx.with_section(UnknownSection::SmartPlaylistOptions),
            [
                (self.unk_5_8, 5),
                (self.unk_15, 15),
                (self.unk_16, 16),
                (self.unk_17_112, 17),
                (tail: self.unk_tail, 112),
            ]
        );
    }
}

/// Maximum recursion depth when parsing nested `SLst` Smart Playlist rule groups.
///
/// Real Apple Music libraries typically nest at depth `1..=2`; deeper trees beyond
/// this bound fall back to [`SmartRuleChild::Raw`] so untrusted inputs cannot trigger
/// a stack overflow while 100% lossless round-tripping is preserved.
pub(crate) const MAX_SLST_NESTING_DEPTH: usize = 32;

/// Payload of `boma` subtype `0x00C9` (`SLst` Smart Playlist Rules List, 136-byte BIG-ENDIAN header + rules).
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct SlstSection {
    /// Offset 4..8: Unknown version/flags (typically `0x00010001`).
    pub unk_4: Unknown<u32>,
    /// Offset 8..12: Number of `SmartPlaylistRule` children (Big-Endian).
    pub rule_count: u32,
    /// Offset 12..16: Conjunction (`0` = Match ALL, `1` = Match ANY) (Big-Endian).
    pub conjunction: u32,
    /// Offset 16..136: 120 bytes of header padding (typically zeros).
    pub unk_16_136: Unknown<[u8; 120]>,
    /// Child rules.
    pub rules: Vec<SmartPlaylistRule>,
}

impl SlstSection {
    fn read_be_with_depth<R: Read + Seek>(reader: &mut R, depth: usize) -> BinResult<Self> {
        let pos = reader.stream_position()?;
        let mut magic = [0u8; 4];
        reader.read_exact(&mut magic)?;
        if &magic != b"SLst" {
            return Err(binrw::Error::BadMagic {
                pos,
                found: Box::new(magic),
            });
        }
        let unk_4 = Unknown::<u32>::read_be(reader)?;
        let rule_count = u32::read_be(reader)?;
        let conjunction = u32::read_be(reader)?;
        let unk_16_136 = Unknown::<[u8; 120]>::read_be(reader)?;

        let rules_pos = reader.stream_position()?;
        let remaining = remaining_stream_bytes(reader)?;
        let min_needed =
            u64::from(rule_count)
                .checked_mul(56)
                .ok_or_else(|| binrw::Error::Custom {
                    pos: rules_pos,
                    err: Box::new(MusicDbError::TruncatedSection {
                        section: "SLst.rules".to_string(),
                        offset: rules_pos,
                        needed: u64::MAX,
                        available: remaining,
                    }),
                })?;
        if min_needed > remaining {
            return Err(binrw::Error::Custom {
                pos: rules_pos,
                err: Box::new(MusicDbError::TruncatedSection {
                    section: "SLst.rules".to_string(),
                    offset: rules_pos,
                    needed: min_needed,
                    available: remaining,
                }),
            });
        }
        let cap = usize::try_from(rule_count).map_err(|_| binrw::Error::Custom {
            pos: rules_pos,
            err: Box::new(MusicDbError::TruncatedSection {
                section: "SLst.rules".to_string(),
                offset: rules_pos,
                needed: min_needed,
                available: remaining,
            }),
        })?;
        let mut rules = Vec::with_capacity(cap);
        for _ in 0..rule_count {
            rules.push(SmartPlaylistRule::read_be_with_depth(reader, depth)?);
        }
        Ok(Self {
            unk_4,
            rule_count,
            conjunction,
            unk_16_136,
            rules,
        })
    }
}

impl BinRead for SlstSection {
    type Args<'a> = ();

    fn read_options<R: Read + Seek>(
        reader: &mut R,
        _endian: Endian,
        _args: Self::Args<'_>,
    ) -> BinResult<Self> {
        Self::read_be_with_depth(reader, 1)
    }
}

impl BinWrite for SlstSection {
    type Args<'a> = ();

    fn write_options<W: Write + Seek>(
        &self,
        writer: &mut W,
        _endian: Endian,
        _args: Self::Args<'_>,
    ) -> BinResult<()> {
        writer.write_all(b"SLst")?;
        self.unk_4.write_be(writer)?;
        self.rule_count.write_be(writer)?;
        self.conjunction.write_be(writer)?;
        self.unk_16_136.write_be(writer)?;
        for rule in &self.rules {
            rule.write_be(writer)?;
        }
        Ok(())
    }
}

impl VisitUnknowns for SlstSection {
    fn visit_unknowns<V: UnknownVisitor>(&self, ctx: UnknownContext, visitor: &mut V) {
        let slst_ctx = ctx.with_section(UnknownSection::Slst);
        visit_unknowns!(visitor, slst_ctx, [(self.unk_4, 4), (self.unk_16_136, 16)]);
        for rule in &self.rules {
            rule.visit_unknowns(slst_ctx, visitor);
        }
    }
}

/// A single Smart Playlist Rule inside `SLst` (56-byte BIG-ENDIAN header + variable-length child).
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct SmartPlaylistRule {
    /// Offset 0..4: Field ID (Big-Endian; 0 = nested `SLst`).
    pub field_id: u32,
    /// Offset 4..8: Comparison method bitflags (Big-Endian).
    pub comparison_method: u32,
    /// Offset 8..12: Nested rule group marker (`0x0100_0000` BE iff `child` is a nested `SLst` rule group, `0` otherwise; 100% bijection).
    pub is_nested_rule_group: u32,
    /// Offset 12..44: Unknown 32 bytes.
    pub unk_12_44: Unknown<[u8; 32]>,
    /// Offset 44..48: Unknown (sometimes 1).
    pub unk_44: Unknown<u32>,
    /// Offset 48..52: Unknown 4 bytes.
    pub unk_48: Unknown<u32>,
    /// Offset 52..56: Byte length of `child` starting at offset 56 (Big-Endian).
    pub child_size: u32,
    /// Parsed child of this rule.
    pub child: SmartRuleChild,
}

impl VisitUnknowns for SmartPlaylistRule {
    fn visit_unknowns<V: UnknownVisitor>(&self, ctx: UnknownContext, visitor: &mut V) {
        let rule_ctx = ctx.with_section(UnknownSection::SmartPlaylistRule);
        visit_unknowns!(
            visitor,
            rule_ctx,
            [(self.unk_12_44, 12), (self.unk_44, 44), (self.unk_48, 48),]
        );
        match &self.child {
            SmartRuleChild::Nested(slst) => slst.visit_unknowns(rule_ctx, visitor),
            SmartRuleChild::Arguments(args) => args.visit_unknowns(rule_ctx, visitor),
            SmartRuleChild::Raw(raw_child) => {
                visitor.visit_unknown(
                    rule_ctx,
                    "raw_child",
                    UnknownSpan::Tail {
                        start: 56,
                        len: raw_child.len(),
                    },
                    raw_child,
                );
            }
            SmartRuleChild::StringUtf16Be { .. } => {}
        }
    }
}

/// Parsed child payload of a [`SmartPlaylistRule`].
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum SmartRuleChild {
    /// Nested `SLst` rule group.
    Nested(Box<SlstSection>),
    /// 68-byte numeric/date/boolean/enum/playlist arguments block (Big-Endian).
    Arguments(SmartPlaylistRuleArguments),
    /// UTF-16 Big-Endian string argument.
    StringUtf16Be {
        /// Exact raw UTF-16BE payload bytes.
        #[cfg_attr(feature = "serde", serde(with = "crate::sections::serde_hex"))]
        raw_bytes: Vec<u8>,
    },
    /// Fallback raw bytes if a rule child does not match the above.
    Raw(Unknown<Vec<u8>>),
}

impl SmartRuleChild {
    /// Decodes the UTF-16BE string value if this child is [`SmartRuleChild::StringUtf16Be`].
    #[must_use]
    pub fn decode_text(&self) -> Option<String> {
        let Self::StringUtf16Be { raw_bytes } = self else {
            return None;
        };
        Some(
            char::decode_utf16(
                raw_bytes.as_chunks::<2>().0.iter().copied().map(u16::from_be_bytes),
            )
            .map(|r| r.unwrap_or(char::REPLACEMENT_CHARACTER))
            .collect(),
        )
    }
}

/// 68-byte Big-Endian arguments block for a `SmartPlaylistRule`.
#[binrw]
#[brw(big)]
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct SmartPlaylistRuleArguments {
    /// Offset 0..8: Primary comparison value (integer, local wall-clock Apple-epoch timestamp — e.g. `23:59:59` local for "is after" date rules, enum value, or playlist persistent ID).
    pub arg_0: i64,
    /// Offset 8..16: Relative time unit multiplier or secondary parameter (typically `1`).
    pub arg_1: i64,
    /// Offset 16..24: Relative time unit seconds or tertiary parameter (typically `1`, `3600`, `86400`, etc.).
    pub arg_2: i64,
    /// Offset 24..32: Upper-bound comparison value for `IN_RANGE` rules (or repetition of `arg_0`).
    pub arg_3: i64,
    /// Offset 32..40: Secondary multiplier for upper bound (typically `1`).
    pub arg_4: i64,
    /// Offset 40..48: Secondary unit for upper bound (typically `1`).
    pub arg_5: i64,
    /// Offset 48..56: Reserved / unknown 64-bit word (`0` across observed libraries).
    pub unk_48_56: Unknown<i64>,
    /// Offset 56..64: Reserved / unknown 64-bit word (`0` across observed libraries).
    pub unk_56_64: Unknown<i64>,
    /// Offset 64..68: Trailing 32-bit word (typically `0`).
    pub unk_64: Unknown<u32>,
}

impl VisitUnknowns for SmartPlaylistRuleArguments {
    fn visit_unknowns<V: UnknownVisitor>(&self, ctx: UnknownContext, visitor: &mut V) {
        visit_unknowns!(
            visitor,
            ctx.with_section(UnknownSection::SmartPlaylistRuleArguments),
            [
                (self.unk_48_56, 48),
                (self.unk_56_64, 56),
                (self.unk_64, 64),
            ]
        );
    }
}

impl SmartPlaylistRule {
    fn read_be_with_depth<R: Read + Seek>(reader: &mut R, depth: usize) -> BinResult<Self> {
        let field_id = u32::read_be(reader)?;
        let comparison_method = u32::read_be(reader)?;
        let is_nested_rule_group = u32::read_be(reader)?;
        let unk_12_44 = Unknown::<[u8; 32]>::read_be(reader)?;
        let unk_44 = Unknown::<u32>::read_be(reader)?;
        let unk_48 = Unknown::<u32>::read_be(reader)?;
        let child_size = u32::read_be(reader)?;

        let payload_offset = reader.stream_position()?;
        let remaining = remaining_stream_bytes(reader)?;
        let needed_bytes = u64::from(child_size);
        if needed_bytes > remaining {
            return Err(binrw::Error::Custom {
                pos: payload_offset,
                err: Box::new(MusicDbError::TruncatedSection {
                    section: "SmartPlaylistRule.child".to_string(),
                    offset: payload_offset,
                    needed: needed_bytes,
                    available: remaining,
                }),
            });
        }
        let payload_len = usize::try_from(child_size).map_err(|_| binrw::Error::Custom {
            pos: payload_offset,
            err: Box::new(MusicDbError::TruncatedSection {
                section: "SmartPlaylistRule.child".to_string(),
                offset: payload_offset,
                needed: needed_bytes,
                available: remaining,
            }),
        })?;
        let mut child_bytes = vec![0u8; payload_len];
        reader.read_exact(&mut child_bytes)?;

        let child = Self::parse_rule_child(
            is_nested_rule_group,
            comparison_method,
            child_bytes,
            payload_offset,
            depth,
        )?;

        Ok(Self {
            field_id,
            comparison_method,
            is_nested_rule_group,
            unk_12_44,
            unk_44,
            unk_48,
            child_size,
            child,
        })
    }

    fn parse_rule_child(
        is_nested_rule_group: u32,
        comparison_method: u32,
        child_bytes: Vec<u8>,
        payload_offset: u64,
        depth: usize,
    ) -> BinResult<SmartRuleChild> {
        if is_nested_rule_group != 0 {
            if depth >= MAX_SLST_NESTING_DEPTH {
                return Ok(SmartRuleChild::Raw(Unknown::new(child_bytes)));
            }
            if child_bytes.len() < 136 {
                return Err(binrw::Error::Custom {
                    pos: payload_offset,
                    err: Box::new(MusicDbError::TruncatedSection {
                        section: "SmartPlaylistRule.nested_SLst".to_string(),
                        offset: payload_offset,
                        needed: 136,
                        available: u64::try_from(child_bytes.len()).unwrap_or(u64::MAX),
                    }),
                });
            }
            let mut cursor = Cursor::new(&child_bytes);
            let slst = SlstSection::read_be_with_depth(&mut cursor, depth + 1)?;
            let consumed = cursor.position();
            let expected_len = u64::try_from(child_bytes.len()).unwrap_or(u64::MAX);
            if consumed != expected_len {
                return Err(binrw::Error::Custom {
                    pos: payload_offset.saturating_add(consumed),
                    err: Box::new(MusicDbError::SectionBoundaryMismatch {
                        section: "SmartPlaylistRule.nested_SLst".to_string(),
                        expected: payload_offset.saturating_add(expected_len),
                        actual: payload_offset.saturating_add(consumed),
                    }),
                });
            }
            return Ok(SmartRuleChild::Nested(Box::new(slst)));
        }
        if SmartOperatorFlags::from_bits_retain(comparison_method)
            .contains(SmartOperatorFlags::STRING_MODE)
            && child_bytes.len().is_multiple_of(2)
        {
            // String comparisons in SLst have `SmartOperatorFlags::STRING_MODE` (0x01000000) set
            return Ok(SmartRuleChild::StringUtf16Be {
                raw_bytes: child_bytes,
            });
        }
        if child_bytes.len() == 68 {
            let mut cursor = Cursor::new(&child_bytes);
            let args = SmartPlaylistRuleArguments::read_be(&mut cursor)?;
            return Ok(SmartRuleChild::Arguments(args));
        }
        Ok(SmartRuleChild::Raw(Unknown::new(child_bytes)))
    }
}

impl BinRead for SmartPlaylistRule {
    type Args<'a> = ();

    fn read_options<R: Read + Seek>(
        reader: &mut R,
        _endian: Endian,
        _args: Self::Args<'_>,
    ) -> BinResult<Self> {
        Self::read_be_with_depth(reader, 1)
    }
}

impl BinWrite for SmartPlaylistRule {
    type Args<'a> = ();

    fn write_options<W: Write + Seek>(
        &self,
        writer: &mut W,
        _endian: Endian,
        _args: Self::Args<'_>,
    ) -> BinResult<()> {
        self.field_id.write_be(writer)?;
        self.comparison_method.write_be(writer)?;
        self.is_nested_rule_group.write_be(writer)?;
        self.unk_12_44.write_be(writer)?;
        self.unk_44.write_be(writer)?;
        self.unk_48.write_be(writer)?;
        self.child_size.write_be(writer)?;

        match &self.child {
            SmartRuleChild::Nested(slst) => slst.write_be(writer)?,
            SmartRuleChild::Arguments(args) => args.write_be(writer)?,
            SmartRuleChild::StringUtf16Be { raw_bytes, .. } => {
                writer.write_all(raw_bytes)?;
            }
            SmartRuleChild::Raw(raw_bytes) => {
                writer.write_all(raw_bytes)?;
            }
        }
        Ok(())
    }
}

impl SmartPlaylistOptions {
    /// Fixed byte size of the structured fields before `unk_tail`.
    pub(crate) const FIXED_SIZE: u64 = 112;

    /// Human-readable name of `limit_unit`, derived from [`SmartLimitUnit`].
    #[must_use]
    pub fn limit_unit_name(&self) -> &'static str {
        match SmartLimitUnit::from(self.limit_unit) {
            SmartLimitUnit::Minutes => "minutes",
            SmartLimitUnit::Megabytes => "MB",
            SmartLimitUnit::Items => "items",
            SmartLimitUnit::Hours => "hours",
            SmartLimitUnit::Gigabytes => "GB",
            SmartLimitUnit::Unknown(_) => "unknown_unit",
        }
    }

    /// Human-readable name of `limit_selection_method` (combined with `negate_limit_selection_method`),
    /// derived from [`SmartSelectionMethod`].
    #[must_use]
    pub fn selection_method_name(&self) -> &'static str {
        match SmartSelectionMethod::from((
            self.limit_selection_method,
            self.negate_limit_selection_method,
        )) {
            SmartSelectionMethod::Random => "random",
            SmartSelectionMethod::Title => "title",
            SmartSelectionMethod::Album => "album",
            SmartSelectionMethod::Artist => "artist",
            SmartSelectionMethod::Genre => "genre",
            SmartSelectionMethod::MostRecentlyAdded => "most recently added",
            SmartSelectionMethod::LeastRecentlyAdded => "least recently added",
            SmartSelectionMethod::MostOftenPlayed => "most often played",
            SmartSelectionMethod::LeastOftenPlayed => "least often played",
            SmartSelectionMethod::MostRecentlyPlayed => "most recently played",
            SmartSelectionMethod::LeastRecentlyPlayed => "least recently played",
            SmartSelectionMethod::HighestRating => "highest rating",
            SmartSelectionMethod::LowestRating => "lowest rating",
            SmartSelectionMethod::MostRecentlyFavorited => "most recently favorited",
            SmartSelectionMethod::LeastRecentlyFavorited => "least recently favorited",
            SmartSelectionMethod::Unknown { .. } => "unknown_selection_method",
        }
    }
}

impl SmartPlaylistRule {
    /// Human-readable name of `field_id` (`0x00` nested group plus every [`SmartField`] variant).
    #[must_use]
    pub fn field_name(&self) -> &'static str {
        if self.field_id == 0x00 {
            return "Nested Group (SLst)";
        }
        match SmartField::from(self.field_id) {
            SmartField::Title => "Title",
            SmartField::Album => "Album",
            SmartField::Artist => "Artist",
            SmartField::BitRate => "Bit Rate",
            SmartField::SampleRate => "Sample Rate",
            SmartField::Year => "Year",
            SmartField::Genre => "Genre",
            SmartField::Kind => "Kind",
            SmartField::DateModified => "Date Modified",
            SmartField::TrackNumber => "Track Number",
            SmartField::Size => "Size",
            SmartField::Time => "Time",
            SmartField::Comments => "Comments",
            SmartField::DateAdded => "Date Added",
            SmartField::Composer => "Composer",
            SmartField::Plays => "Plays",
            SmartField::LastPlayed => "Last Played",
            SmartField::DiscNumber => "Disc Number",
            SmartField::Rating => "Rating",
            SmartField::Checked => "Checked",
            SmartField::Compilation => "Compilation",
            SmartField::Bpm => "BPM",
            SmartField::AlbumArtwork => "Album Artwork",
            SmartField::Grouping => "Grouping",
            SmartField::Playlist => "Playlist",
            SmartField::Purchased => "Purchased",
            SmartField::Description => "Description",
            SmartField::Category => "Category",
            SmartField::MediaKind => "Media Kind",
            SmartField::Skips => "Skips",
            SmartField::LastSkipped => "Last Skipped",
            SmartField::AlbumArtist => "Album Artist",
            SmartField::SortTitle => "Sort Title",
            SmartField::SortAlbum => "Sort Album",
            SmartField::SortArtist => "Sort Artist",
            SmartField::SortAlbumArtist => "Sort Album Artist",
            SmartField::SortComposer => "Sort Composer",
            SmartField::SortShow => "Sort Show",
            SmartField::VideoRating => "Video Rating",
            SmartField::AlbumRating => "Album Rating",
            SmartField::Location => "Location",
            SmartField::CloudStatus => "Cloud Status",
            SmartField::Favorite => "Favorite",
            SmartField::AlbumFavorite => "Album Favorite",
            SmartField::Work => "Work",
            SmartField::MovementName => "Movement Name",
            SmartField::MovementNumber => "Movement Number",
            SmartField::HasVideo => "Has Video",
            SmartField::Unknown(_) => "Unknown",
        }
    }

    /// Human-readable description of `comparison_method`, derived from [`SmartOperator`].
    #[must_use]
    pub fn comparison_description(&self) -> &'static str {
        let flags = SmartOperator::flags(self.comparison_method);
        let is_str_eq = flags.contains(SmartOperatorFlags::IS | SmartOperatorFlags::STRING_MODE);

        match SmartOperator::from(self.comparison_method) {
            SmartOperator::Is if is_str_eq => "is (string)",
            SmartOperator::IsNot if is_str_eq => "is not (string)",
            SmartOperator::Is => "is",
            SmartOperator::IsNot => "is not",
            SmartOperator::Contains => "contains",
            SmartOperator::DoesNotContain => "does not contain",
            SmartOperator::StartsWith => "starts with",
            SmartOperator::EndsWith => "ends with",
            SmartOperator::GreaterThan => "is greater than",
            SmartOperator::LessThan => "is less than",
            SmartOperator::InRange => "is in the range",
            SmartOperator::NotInRange => "is not in the range",
            SmartOperator::InTheLast => "is in the last",
            SmartOperator::NotInTheLast => "is not in the last",
            SmartOperator::Unknown(_) => "unknown_comparison",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_method_name_covers_favorited_0x7b() {
        let most = SmartPlaylistOptions {
            limit_selection_method: 0x7B,
            negate_limit_selection_method: 0,
            ..Default::default()
        };
        assert_eq!(most.selection_method_name(), "most recently favorited");

        let least = SmartPlaylistOptions {
            limit_selection_method: 0x7B,
            negate_limit_selection_method: 1,
            ..Default::default()
        };
        assert_eq!(least.selection_method_name(), "least recently favorited");
    }

    #[test]
    fn rule_labels_delegate_to_model_enums() {
        let make_rule = |field_id: u32, comparison_method: u32| SmartPlaylistRule {
            field_id,
            comparison_method,
            is_nested_rule_group: 0,
            unk_12_44: Unknown::new([0; 32]),
            unk_44: Unknown::new(0),
            unk_48: Unknown::new(0),
            child_size: 0,
            child: SmartRuleChild::Raw(Unknown::new(Vec::new())),
        };
        assert_eq!(make_rule(0x00, 0).field_name(), "Nested Group (SLst)");
        assert_eq!(make_rule(0x02, 0).field_name(), "Title");
        assert_eq!(make_rule(0xFF, 0).field_name(), "Unknown");
        assert_eq!(
            make_rule(0x02, (SmartOperatorFlags::IS | SmartOperatorFlags::STRING_MODE).bits())
                .comparison_description(),
            "is (string)"
        );
        assert_eq!(
            make_rule(
                0x02,
                (SmartOperatorFlags::IS
                    | SmartOperatorFlags::STRING_MODE
                    | SmartOperatorFlags::NEGATE)
                    .bits()
            )
            .comparison_description(),
            "is not (string)"
        );
        assert_eq!(
            make_rule(0x3C, SmartOperatorFlags::BITWISE_ALL.bits()).comparison_description(),
            "is"
        );
        assert_eq!(make_rule(0x02, 0).comparison_description(), "unknown_comparison");
    }

    #[test]
    fn string_rule_starting_with_slst_bytes_parses_as_string_not_nested_group() {
        // U+534C U+7374 ("卌獴") encodes in UTF-16BE as b"SLst" — must dispatch on
        // `is_nested_rule_group` rather than sniffing the child payload prefix.
        let text = "\u{534C}\u{7374} Rush";
        let utf16be: Vec<u8> = text.encode_utf16().flat_map(u16::to_be_bytes).collect();
        assert_eq!(&utf16be[..4], b"SLst");

        let mut raw = vec![0u8; 136 + 56 + utf16be.len()];
        raw[0..4].copy_from_slice(b"SLst");
        raw[8..12].copy_from_slice(&1u32.to_be_bytes()); // rule_count = 1
        raw[136..140].copy_from_slice(&0x02u32.to_be_bytes()); // field_id = Title
        raw[140..144].copy_from_slice(&0x0100_0002u32.to_be_bytes()); // STRING_MODE | CONTAINS
        raw[144..148].copy_from_slice(&0u32.to_be_bytes()); // is_nested_rule_group = 0
        raw[188..192].copy_from_slice(&u32::try_from(utf16be.len()).unwrap().to_be_bytes());
        raw[192..].copy_from_slice(&utf16be);

        let parsed = SlstSection::read_be(&mut Cursor::new(&raw))
            .expect("UTF-16BE string rule starting with b\"SLst\" must parse cleanly");
        assert_eq!(parsed.rules.len(), 1);
        assert!(matches!(&parsed.rules[0].child, SmartRuleChild::StringUtf16Be { .. }));
        assert_eq!(parsed.rules[0].child.decode_text().as_deref(), Some(text));

        let mut out = Cursor::new(Vec::new());
        parsed.write_be(&mut out).expect("round-trip SLst");
        assert_eq!(out.into_inner(), raw);
    }
}
