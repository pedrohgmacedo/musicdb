use binrw::binrw;

use super::boma::{BomaSection, visit_bomas};
use super::read_bounded_vec;
use super::timestamp::AppleTimestamp;
use super::unknown::{
    Unknown, UnknownContext, UnknownEntity, UnknownSection, UnknownVisitor, VisitUnknowns,
    read_unknown_tail, visit_unknowns,
};

/// Library master header (`plma`, typically 194 bytes in modern Apple Music, 160 in Catalina).
///
/// Note: On Windows Apple Music v1.7, `Settings -> Playback` controls (`Sound Check`, `Crossfade`,
/// and `Sound Enhancer` + slider position) live in app-global UWP preferences outside
/// `.musiclibrary` (verified by zero `plma` / `Library Preferences.musicdb` / `Preferences.plist`
/// diff and persistence across library swaps).
#[binrw]
#[brw(little, magic = b"plma")]
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct LibraryMasterHeader {
    /// Offset 4: Header size in bytes (194 or 160, minimum 160).
    pub header_size: u32,
    /// Offset 8: Number of `boma` subsections that follow.
    pub boma_count: u32,
    /// Offset 12..16: iCloud Music Library (Sync Library) state (`0` = never synced / fresh local library, `1` = Sync Library enabled, `2` = previously synced, currently disabled or signed out).
    pub cloud_library_state: u32,
    /// Offset 16..20: Last iCloud Music Library sync timestamp (UTC Apple timestamp; `0` when Sync Library is off).
    pub date_cloud_synced: AppleTimestamp,
    /// Offset 20..24: Unknown 4 bytes — previously misidentified as `date_last_modified`. Always `0` when Sync Library is off (`cloud_library_state != 1`). When Sync Library is on, holds a future Apple-epoch deadline: `+6.4..+7.7 days` on settled libraries or immediately after a full cloud rebuild (`2026-11-14/baseline`, `02_signed_back_in_synced`, `Prev[2026-10-28]`), pulling in to `hfma.date_modified` (UTC) shifted by `hfma.timezone_offset_seconds` plus `+6m48s..+9m58s` on normal/dirty saves (e.g. dropping from `+6.4d` to `+6m48s` offline in `2026-11-14/offline-delete`) — likely a scheduled next cloud-sync deadline, not last-modified.
    pub unk_20: Unknown<u32>,
    /// Offset 24: Legacy checkbox "Settings -> General -> Show -> Songs list checkboxes" (`0` or `1`; remains `0` on Windows Apple Music v1.7 where this UI toggle lives outside `.musicdb`).
    pub checkbox_show_song_list_checkboxes: u8,
    /// Offset 25..46: Unknown 21 bytes.
    pub unk_25_46: Unknown<[u8; 21]>,
    /// Offset 46..54: iCloud Music Library owner Apple Store account ID (`dsid`; persists even when signed out with `cloud_library_state == 2`, `0` only on never-synced libraries with `cloud_library_state == 0`).
    pub apple_store_account_id_1: u64,
    /// Offset 54..58: Unknown 4 bytes (`[0x04, 0x01, 0x00, 0x00]` / `0x0104` across 2024–2026 when Sync Library is on; `[0x02, 0x00, 0x00, 0x00]` / `0x0002` whenever Sync Library is off or never synced).
    pub unk_54_58: Unknown<[u8; 4]>,
    /// Offset 58..66: Library Persistent ID.
    pub library_persistent_id: u64,
    /// Offset 66..68: Monotonic iCloud Music Library database revision (`0` when Sync Library is off or never synced).
    pub cloud_database_revision: u16,
    /// Offset 68..72: Unknown 4 bytes (low `u16` `68..70` is `305` / `0x0131` across 2024–2026 iff Sync Library is on, `0` when off; high `u16` `70..72` is `8` on all synced or previously-synced libraries and `0` on never-synced fresh libraries).
    pub unk_68: Unknown<u32>,
    /// Offset 72..84: Unknown 12 bytes (byte `78` / `unk_72_84[6]` is `1` iff Sync Library is on and `0` whenever Sync Library is off or never synced).
    pub unk_72_84: Unknown<[u8; 12]>,
    /// Offset 84..92: iCloud Music Library owner Apple Store account ID (`dsid`, repeated mirror of `apple_store_account_id_1`; persists when signed out, `0` only on never-synced libraries).
    pub apple_store_account_id_2: u64,
    /// Offset 92..100: Secondary Library Persistent ID (`0` on brand-new fresh libraries; matches `library_persistent_id` on migrated/synced libraries; mirrored in `boma 0x01FF[16..24]`).
    pub library_persistent_id_2: u64,
    /// Offset 100..104: Unknown 4 bytes (`1` on normal, cleanly signed-out, fresh, and re-signed-in libraries; observed flipping `1 -> 0` when opening a previously-synced library while already signed out from another library, then restoring to `1` on re-sign-in).
    pub unk_100: Unknown<u32>,
    /// Offset 104..112: Store / `Jalisco` / machine-authorized Apple Store account ID (`dsid`; persists even on brand-new libraries created while signed out).
    pub apple_store_account_id: u64,
    /// Offset 112..120: Cloud purchase-history (`Jalisco`) revision / last-modified timestamp (Unix epoch seconds since `1970-01-01T00:00:00Z`; `0` on signed-out or local libraries).
    pub date_cloud_purchase_history_modified: u64,
    /// Offset 120..124: Store / account (`Jalisco`) lease expiration timestamp (UTC Apple timestamp; typically +7 days when signed in online, current UTC on a library created signed-in offline, `0` when signed out; populated even when Sync Library is off).
    pub date_account_lease_expires: AppleTimestamp,
    /// Offset 124..128: Unknown 4 bytes.
    pub unk_124: Unknown<u32>,
    /// Offset 128..132: Unknown 4 bytes (`0` on brand-new fresh libraries; grows with library history, e.g. `4812 -> 5607 -> 5786` across 2024–2026).
    pub unk_128: Unknown<u32>,
    /// Offset 132..136: Unknown 4 bytes.
    pub unk_132: Unknown<u32>,
    /// Offset 136..140: Unknown 4 bytes (`256` / `0x0100` on fresh libraries vs `524` / `0x020C` on mature libraries; byte `137` flipped `2 -> 1` (`524 -> 268`) exclusively in the two captures where `date_account_lease_expires` was non-zero and expired (+2h24m), while remaining `524` in `2026-11-01` where only `date_cloud_library_lease_expires` was expired (-2s) and reverting `268 -> 524` 7 minutes later in the exact save that renewed `date_account_lease_expires` to +7.1d — decoupled from `Trailer` rotation and auth events).
    pub unk_136: Unknown<u32>,
    /// Offset 140..144: Unknown 4 bytes.
    pub unk_140: Unknown<u32>,
    /// Offset 144..148: Unknown 4 bytes (`0` on brand-new v1.7.0.156 offline libraries, `0x0001_0000` on older blank libraries, `0x0101_0000` — byte `147 = 1` — on mature libraries).
    pub unk_144: Unknown<u32>,
    /// Offset 148: Checkbox "Settings -> Files -> Keep Music Media folder organized" (0 or 1).
    pub checkbox_keep_media_folder_organized: u8,
    /// Offset 149..160: Unknown 11 bytes.
    pub unk_149_160: Unknown<[u8; 11]>,
    /// Offset 160..170: Unknown 10 bytes (present when `header_size >= 170`; byte `162` is `1` on mature Apple Music libraries, `2` on brand-new v1.7.0.156 offline Music libraries, and `0` on Apple TV libraries).
    #[br(if(header_size >= 170))]
    pub unk_160_170: Option<Unknown<[u8; 10]>>,
    /// Offset 170..174: `AMPLibraryAgent` library domain ID (present when `header_size >= 174`; `1` = Apple Music `Library.musicdb` + `Library Preferences`, `2` = Apple TV `Library.tvdb` + `Library Preferences`; mirrored in `boma 0x01FF[0..4]`).
    #[br(if(header_size >= 174))]
    pub library_domain: Option<u32>,
    /// Offset 174..178: Cloud sync schema version (present when `header_size >= 178`; monotonically increases across Apple Music releases, e.g. `7 -> 9 -> 10 -> 11 -> 12` across v1.4.6–v1.7.3, when Sync Library is on; resets to `0` whenever Sync Library is off or never synced).
    #[br(if(header_size >= 178))]
    pub cloud_sync_schema_version: Option<u32>,
    /// Offset 178..182: Local library schema version (present when `header_size >= 182`; monotonically increases across Apple Music releases, e.g. `4 -> 5 -> 8` across v1.4.6–v1.7.0; `0` on brand-new v1.7.0.156 offline libraries and persists on sign-out).
    #[br(if(header_size >= 182))]
    pub local_schema_version: Option<u32>,
    /// Offset 182..186: iCloud Music Library (Sync Library) ~7-day lease expiration timestamp (UTC Apple timestamp; tracks `date_account_lease_expires` within seconds when Sync Library is on, advances independently offline, and is `0` whenever Sync Library is off — even when signed in online; present when `header_size >= 186`).
    #[br(if(header_size >= 186))]
    pub date_cloud_library_lease_expires: Option<AppleTimestamp>,
    /// Remaining bytes up to `header_size` beyond 186 (e.g. 8 zero bytes `186..194` when `header_size == 194`).
    #[br(parse_with = read_unknown_tail, args(header_size, LibraryMasterHeader::tail_start_offset(header_size), "plma"))]
    pub unk_tail: Unknown<Vec<u8>>,
}

impl LibraryMasterHeader {
    /// Returns the minimum byte offset at which `unk_tail` begins for a given `header_size`.
    #[must_use]
    pub(crate) const fn tail_start_offset(header_size: u32) -> u32 {
        if header_size >= 186 {
            186
        } else if header_size >= 182 {
            182
        } else if header_size >= 178 {
            178
        } else if header_size >= 174 {
            174
        } else if header_size >= 170 {
            170
        } else {
            160
        }
    }

    /// Returns the total byte length serialized by this header based on its populated optional fields and `unk_tail`.
    #[must_use]
    pub(crate) fn expected_header_size(&self) -> u64 {
        160u64
            .saturating_add(if self.unk_160_170.is_some() { 10 } else { 0 })
            .saturating_add(if self.library_domain.is_some() { 4 } else { 0 })
            .saturating_add(if self.cloud_sync_schema_version.is_some() {
                4
            } else {
                0
            })
            .saturating_add(if self.local_schema_version.is_some() {
                4
            } else {
                0
            })
            .saturating_add(if self.date_cloud_library_lease_expires.is_some() {
                4
            } else {
                0
            })
            .saturating_add(u64::try_from(self.unk_tail.len()).unwrap_or(u64::MAX))
    }
}

impl VisitUnknowns for LibraryMasterHeader {
    fn visit_unknowns<V: UnknownVisitor>(&self, ctx: UnknownContext, visitor: &mut V) {
        let tail_start = usize::try_from(Self::tail_start_offset(self.header_size)).unwrap_or(160);
        visit_unknowns!(
            visitor,
            ctx.with_section(UnknownSection::LibraryMaster),
            [
                (self.unk_20, 20),
                (self.unk_25_46, 25),
                (self.unk_54_58, 54),
                (self.unk_68, 68),
                (self.unk_72_84, 72),
                (self.unk_100, 100),
                (self.unk_124, 124),
                (self.unk_128, 128),
                (self.unk_132, 132),
                (self.unk_136, 136),
                (self.unk_140, 140),
                (self.unk_144, 144),
                (self.unk_149_160, 149),
                (?self.unk_160_170, 160),
                (tail: self.unk_tail, tail_start),
            ]
        );
    }
}

/// Complete library master section (`plma`) including its `boma` children.
#[binrw]
#[brw(little)]
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct LibraryMasterSection {
    /// The `plma` library master header.
    pub header: LibraryMasterHeader,
    /// Metadata `boma` children attached to the library master section.
    #[br(parse_with = read_bounded_vec, args(header.boma_count, 16, "plma.bomas"))]
    pub bomas: Vec<BomaSection>,
}

impl VisitUnknowns for LibraryMasterSection {
    fn visit_unknowns<V: UnknownVisitor>(&self, ctx: UnknownContext, visitor: &mut V) {
        let master_ctx = ctx
            .with_section(UnknownSection::LibraryMaster)
            .with_entity(UnknownEntity::Library)
            .with_subcontext(None);
        self.header.visit_unknowns(master_ctx, visitor);
        visit_bomas(&self.bomas, UnknownSection::PlmaBoma, master_ctx, visitor);
    }
}
