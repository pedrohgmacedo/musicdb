use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::{self, Write as _};

use serde::{Deserialize, Serialize};

use musicdb::PersistentId;
use musicdb::export::{AlbumRow, ArtistRow, PlaylistRow, TrackRow};
use musicdb::model::{Album, Artist, Library, Playlist, SocialProfile, Track};
use musicdb::sections::{
    AlbumItem, ArtistItem, BomaPayload, BomaSection, CloudDeletionItem, HfmaHeader, HsmaChild,
    LibraryMasterSection, PlaylistItem, RawLibraryFile, SectionKind, SocialProfileItem, TrackItem,
    TrackNumerics,
};

use super::{diff_4byte_words, serialize_le};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct LibraryDiffReport {
    pub(crate) hfma_changed_4byte_offsets: Vec<(usize, u32, u32)>,
    pub(crate) inner_hfma_changed_4byte_offsets: Vec<(usize, u32, u32)>,
    pub(crate) hsma_10_hex_a: Option<String>,
    pub(crate) hsma_10_hex_b: Option<String>,
    pub(crate) plma_changed_4byte_offsets: Vec<(usize, u32, u32)>,
    pub(crate) plma_boma_changes: Vec<String>,
    pub(crate) section_diffs: Vec<String>,
    pub(crate) tracks_in_a: usize,
    pub(crate) tracks_in_b: usize,
    pub(crate) common_tracks: usize,
    pub(crate) added_tracks: Vec<String>,
    pub(crate) removed_tracks: Vec<String>,
    pub(crate) itma_offset_change_frequencies: BTreeMap<usize, usize>,
    pub(crate) track_numerics_offset_change_frequencies: BTreeMap<usize, usize>,
    pub(crate) sample_track_diffs: Vec<TrackDiffSample>,
    pub(crate) album_diffs: Vec<String>,
    pub(crate) artist_diffs: Vec<String>,
    pub(crate) playlist_diffs: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct TrackDiffSample {
    pub(crate) persistent_id: String,
    pub(crate) title: Option<String>,
    pub(crate) artist: Option<String>,
    pub(crate) high_level_changes: Vec<String>,
    pub(crate) itma_changed_4byte_offsets: Vec<(usize, u32, u32)>,
    pub(crate) numerics_changed_4byte_offsets: Vec<(usize, u32, u32)>,
    pub(crate) plays_skips_changed_4byte_offsets: Vec<(usize, u32, u32)>,
}

#[derive(Default)]
struct DiffInputs<'a> {
    inner_hfma: Option<&'a HfmaHeader>,
    hsma_10_hex: Option<String>,
    other_unknown_hsmas: BTreeMap<u32, Vec<(String, String)>>,
    plma: Option<&'a LibraryMasterSection>,
    albums: HashMap<u64, &'a AlbumItem>,
    artists: HashMap<u64, &'a ArtistItem>,
    playlists: HashMap<u64, &'a PlaylistItem>,
    tracks: HashMap<u64, &'a TrackItem>,
    pending_deletions: Vec<&'a CloudDeletionItem>,
    social_profiles: HashMap<u64, &'a SocialProfileItem>,
    padding_sizes: Vec<usize>,
}

impl<'a> DiffInputs<'a> {
    fn from_raw(raw: &'a RawLibraryFile) -> Self {
        let mut inputs = Self::default();
        for hsma in &raw.sections {
            match &hsma.child {
                HsmaChild::InnerHfma(hfma) => inputs.inner_hfma = Some(hfma),
                HsmaChild::LibraryMaster(plma) => inputs.plma = Some(plma),
                HsmaChild::AlbumList(list) => {
                    for album in &list.albums {
                        inputs.albums.insert(album.header.album_persistent_id, album);
                    }
                }
                HsmaChild::ArtistList(list) => {
                    for artist in &list.artists {
                        inputs.artists.insert(artist.header.artist_persistent_id, artist);
                    }
                }
                HsmaChild::TrackList(ltma) => {
                    for track in &ltma.tracks {
                        inputs.tracks.insert(track.header.track_persistent_id, track);
                    }
                }
                HsmaChild::PlaylistList(list) => {
                    for playlist in &list.playlists {
                        inputs
                            .playlists
                            .insert(playlist.header.playlist_persistent_id, playlist);
                    }
                }
                HsmaChild::PendingCloudDeletions(dcma) => {
                    inputs.pending_deletions.extend(&dcma.items);
                }
                HsmaChild::SocialProfileList(lsma) => {
                    for profile in &lsma.profiles {
                        inputs
                            .social_profiles
                            .insert(profile.header.profile_persistent_id, profile);
                    }
                }
                HsmaChild::Padding(lpma) => {
                    inputs.padding_sizes.push(lpma.raw_bytes.len() + 8);
                }
                HsmaChild::Unknown {
                    kind: SectionKind::Trailer,
                    raw_bytes,
                    ..
                } => {
                    inputs.hsma_10_hex = Some(hex::encode(raw_bytes));
                }
                HsmaChild::Unknown {
                    kind,
                    signature,
                    raw_bytes,
                } => {
                    let sig = String::from_utf8_lossy(signature).into_owned();
                    inputs
                        .other_unknown_hsmas
                        .entry(u32::from(*kind))
                        .or_default()
                        .push((sig, hex::encode(raw_bytes)));
                }
                HsmaChild::Skipped { .. } => {}
                other => unreachable!("unhandled HsmaChild variant in diff: {other:?}"),
            }
        }
        inputs
    }
}

struct ExportRowMaps<'a> {
    albums: HashMap<PersistentId, &'a AlbumRow<'a>>,
    artists: HashMap<PersistentId, &'a ArtistRow<'a>>,
    tracks: HashMap<PersistentId, &'a TrackRow<'a>>,
    playlists: HashMap<PersistentId, &'a PlaylistRow<'a>>,
}

impl<'a> ExportRowMaps<'a> {
    fn from_export(export: &'a musicdb::LibraryExport<'a>) -> Self {
        Self {
            albums: export.albums.iter().map(|r| (r.persistent_id, r)).collect(),
            artists: export.artists.iter().map(|r| (r.persistent_id, r)).collect(),
            tracks: export.tracks.iter().map(|r| (r.persistent_id, r)).collect(),
            playlists: export.playlists.iter().map(|r| (r.persistent_id, r)).collect(),
        }
    }
}

/// Compares two `RawLibraryFile` snapshots at both the high-level (`Library::to_export()`)
/// and 4-byte word offset levels for headers, tracks, albums, artists, playlists, and aux sections.
pub(crate) fn diff_libraries(raw_a: &RawLibraryFile, raw_b: &RawLibraryFile) -> LibraryDiffReport {
    let hfma_changed_4byte_offsets =
        diff_4byte_words(&raw_a.outer_header, &raw_b.outer_header, &[]);
    let left = DiffInputs::from_raw(raw_a);
    let right = DiffInputs::from_raw(raw_b);

    let inner_hfma_changed_4byte_offsets = match (left.inner_hfma, right.inner_hfma) {
        (Some(a), Some(b)) => diff_4byte_words(a, b, &[]),
        _ => Vec::new(),
    };

    let lib_a = Library::from(raw_a);
    let lib_b = Library::from(raw_b);
    let export_a = lib_a.to_export().ok();
    let export_b = lib_b.to_export().ok();
    let rows_a = export_a.as_ref().map(ExportRowMaps::from_export);
    let rows_b = export_b.as_ref().map(ExportRowMaps::from_export);

    let (plma_changed_4byte_offsets, plma_boma_changes) = diff_plma(left.plma, right.plma);
    let section_diffs = diff_aux_sections(&left, &right, raw_a, raw_b);
    let album_diffs = diff_albums(&left.albums, &right.albums, rows_a.as_ref(), rows_b.as_ref());
    let artist_diffs =
        diff_artists(&left.artists, &right.artists, rows_a.as_ref(), rows_b.as_ref());
    let playlist_diffs =
        diff_playlists(&left.playlists, &right.playlists, rows_a.as_ref(), rows_b.as_ref());
    let tracks_diff = diff_tracks(&left.tracks, &right.tracks, rows_a.as_ref(), rows_b.as_ref());

    LibraryDiffReport {
        hfma_changed_4byte_offsets,
        inner_hfma_changed_4byte_offsets,
        hsma_10_hex_a: left.hsma_10_hex,
        hsma_10_hex_b: right.hsma_10_hex,
        plma_changed_4byte_offsets,
        plma_boma_changes,
        section_diffs,
        tracks_in_a: left.tracks.len(),
        tracks_in_b: right.tracks.len(),
        common_tracks: tracks_diff.common_tracks,
        added_tracks: tracks_diff.added_tracks,
        removed_tracks: tracks_diff.removed_tracks,
        itma_offset_change_frequencies: tracks_diff.itma_freq,
        track_numerics_offset_change_frequencies: tracks_diff.numerics_freq,
        sample_track_diffs: tracks_diff.samples,
        album_diffs,
        artist_diffs,
        playlist_diffs,
    }
}

fn diff_export_rows<T: Serialize + PartialEq>(row_a: &T, row_b: &T) -> Vec<String> {
    if row_a == row_b {
        return Vec::new();
    }
    let (Ok(serde_json::Value::Object(map_a)), Ok(serde_json::Value::Object(map_b))) =
        (serde_json::to_value(row_a), serde_json::to_value(row_b))
    else {
        return Vec::new();
    };
    let mut changes = Vec::new();
    for (key, val_a) in &map_a {
        if let Some(val_b) = map_b.get(key)
            && val_a != val_b
        {
            changes.push(format!("{key}: {val_a} -> {val_b}"));
        }
    }
    changes
}

fn diff_aux_sections(
    left: &DiffInputs<'_>,
    right: &DiffInputs<'_>,
    raw_a: &RawLibraryFile,
    raw_b: &RawLibraryFile,
) -> Vec<String> {
    let mut diffs = Vec::new();
    if left.inner_hfma.is_some() != right.inner_hfma.is_some() {
        diffs.push(format!(
            "InnerHfma presence: {} -> {}",
            left.inner_hfma.is_some(),
            right.inner_hfma.is_some()
        ));
    }
    diff_pending_deletions(&left.pending_deletions, &right.pending_deletions, &mut diffs);
    diff_social_profiles(&left.social_profiles, &right.social_profiles, &mut diffs);
    if left.padding_sizes != right.padding_sizes {
        diffs.push(format!(
            "LPma padding sections: {:?} -> {:?}",
            left.padding_sizes, right.padding_sizes
        ));
    }
    diff_unknown_hsmas(&left.other_unknown_hsmas, &right.other_unknown_hsmas, &mut diffs);
    if raw_a.trailing_bytes != raw_b.trailing_bytes {
        diffs.push(format!(
            "file trailing_bytes: {} bytes ({}) -> {} bytes ({})",
            raw_a.trailing_bytes.len(),
            hex::encode(raw_a.trailing_bytes.as_slice()),
            raw_b.trailing_bytes.len(),
            hex::encode(raw_b.trailing_bytes.as_slice())
        ));
    }
    diffs
}

fn diff_pending_deletions(
    left: &[&CloudDeletionItem],
    right: &[&CloudDeletionItem],
    diffs: &mut Vec<String>,
) {
    if left == right {
        return;
    }
    let sagas_a: Vec<u64> = left.iter().map(|d| d.cloud_saga_id).collect();
    let sagas_b: Vec<u64> = right.iter().map(|d| d.cloud_saga_id).collect();
    diffs.push(format!(
        "DCma pending cloud deletions: {} -> {} (sagas {sagas_a:?} -> {sagas_b:?})",
        left.len(),
        right.len()
    ));
}

fn diff_social_profiles(
    left: &HashMap<u64, &SocialProfileItem>,
    right: &HashMap<u64, &SocialProfileItem>,
    diffs: &mut Vec<String>,
) {
    let all_ids: BTreeSet<u64> = left.keys().chain(right.keys()).copied().collect();
    for pid in all_ids {
        match (left.get(&pid), right.get(&pid)) {
            (None, Some(&rb)) => {
                let model = SocialProfile::from(rb);
                diffs.push(format!(
                    "+ ADDED SOCIAL PROFILE {pid:016X}: name={:?} handle={:?}",
                    model.name, model.handle
                ));
            }
            (Some(&ra), None) => {
                let model = SocialProfile::from(ra);
                diffs.push(format!(
                    "- REMOVED SOCIAL PROFILE {pid:016X}: name={:?} handle={:?}",
                    model.name, model.handle
                ));
            }
            (Some(&ra), Some(&rb)) => {
                let off_diffs = diff_4byte_words(&ra.header, &rb.header, &[8]);
                let boma_diffs = diff_boma_lists("isma", &ra.bomas, &rb.bomas, false, false);
                if !off_diffs.is_empty() || !boma_diffs.is_empty() {
                    let model = SocialProfile::from(rb);
                    diffs.push(format!(
                        "~ CHANGED SOCIAL PROFILE {pid:016X} ({:?}): offsets={off_diffs:?} bomas={boma_diffs:?}",
                        model.name
                    ));
                }
            }
            (None, None) => {}
        }
    }
}

fn diff_unknown_hsmas(
    left: &BTreeMap<u32, Vec<(String, String)>>,
    right: &BTreeMap<u32, Vec<(String, String)>>,
    diffs: &mut Vec<String>,
) {
    let all_kinds: BTreeSet<u32> = left.keys().chain(right.keys()).copied().collect();
    for kind in all_kinds {
        let a = left.get(&kind);
        let b = right.get(&kind);
        if a != b {
            diffs.push(format!(
                "unknown hsma subtype={kind} ({}): {} instance(s) -> {} instance(s)",
                SectionKind::from(kind),
                a.map_or(0, Vec::len),
                b.map_or(0, Vec::len)
            ));
        }
    }
}

fn diff_plma(
    plma_a: Option<&LibraryMasterSection>,
    plma_b: Option<&LibraryMasterSection>,
) -> (Vec<(usize, u32, u32)>, Vec<String>) {
    let (Some(left), Some(right)) = (plma_a, plma_b) else {
        return (Vec::new(), Vec::new());
    };
    let changed_offsets = diff_4byte_words(&left.header, &right.header, &[]);
    let boma_changes = diff_boma_lists("plma", &left.bomas, &right.bomas, false, true);
    (changed_offsets, boma_changes)
}

fn group_bomas_by_subtype(
    bomas: &[BomaSection],
    skip_playlist_items: bool,
) -> BTreeMap<u32, Vec<&BomaSection>> {
    let mut grouped: BTreeMap<u32, Vec<&BomaSection>> = BTreeMap::new();
    for boma in bomas {
        if skip_playlist_items
            && matches!(
                boma.payload,
                BomaPayload::PlaylistItem(_) | BomaPayload::PlaylistItemCompact(_)
            )
        {
            continue;
        }
        grouped.entry(boma.subtype).or_default().push(boma);
    }
    grouped
}

fn diff_boma_lists(
    prefix: &str,
    left: &[BomaSection],
    right: &[BomaSection],
    skip_playlist_items: bool,
    include_hex: bool,
) -> Vec<String> {
    let map_a = group_bomas_by_subtype(left, skip_playlist_items);
    let map_b = group_bomas_by_subtype(right, skip_playlist_items);
    let subtypes: BTreeSet<u32> = map_a.keys().chain(map_b.keys()).copied().collect();
    let mut changes = Vec::new();
    for subtype in subtypes {
        let list_a = map_a.get(&subtype).map_or(&[][..], Vec::as_slice);
        let list_b = map_b.get(&subtype).map_or(&[][..], Vec::as_slice);
        if list_a.len() == list_b.len()
            && list_a.iter().zip(list_b).all(|(a, b)| a.payload == b.payload)
        {
            continue;
        }
        let sample = list_b.first().or_else(|| list_a.first()).copied();
        let name = sample.map_or("Unknown", BomaSection::subtype_name);
        let label = if prefix.is_empty() {
            format!("boma 0x{subtype:04X} ({name})")
        } else {
            format!("{prefix} boma 0x{subtype:04X} ({name})")
        };
        let action = match (list_a.is_empty(), list_b.is_empty()) {
            (true, false) => "added",
            (false, true) => "removed",
            _ => "changed",
        };
        if include_hex {
            let hex_a = format_boma_group_hex(list_a);
            let hex_b = format_boma_group_hex(list_b);
            changes.push(format!("{label} {action}:\n      A: {hex_a}\n      B: {hex_b}"));
        } else if list_a.len() != list_b.len() && !list_a.is_empty() && !list_b.is_empty() {
            changes.push(format!("{label} {action} ({} -> {})", list_a.len(), list_b.len()));
        } else {
            changes.push(format!("{label} {action}"));
        }
    }
    changes
}

fn format_boma_group_hex(bomas: &[&BomaSection]) -> String {
    if bomas.is_empty() {
        return "<none>".to_string();
    }
    bomas
        .iter()
        .map(|b| encode_boma_body_hex(b))
        .collect::<Vec<_>>()
        .join(" | ")
}

fn encode_boma_body_hex(boma: &BomaSection) -> String {
    let bytes = serialize_le(boma);
    let Some(body) = bytes.get(20..) else {
        return String::new();
    };
    hex::encode(body)
}

fn diff_albums(
    left_albums: &HashMap<u64, &AlbumItem>,
    right_albums: &HashMap<u64, &AlbumItem>,
    rows_a: Option<&ExportRowMaps<'_>>,
    rows_b: Option<&ExportRowMaps<'_>>,
) -> Vec<String> {
    let mut diffs = Vec::new();
    let all_ids: BTreeSet<u64> = left_albums.keys().chain(right_albums.keys()).copied().collect();
    for apid in all_ids {
        match (left_albums.get(&apid), right_albums.get(&apid)) {
            (None, Some(&ab)) => {
                let model_b = Album::from(ab);
                diffs.push(format!(
                    "+ ADDED ALBUM {apid:016X}: title={:?} artist={:?} album_artist={:?} is_comp={}",
                    model_b.title, model_b.artist, model_b.album_artist, model_b.is_compilation
                ));
            }
            (Some(&aa), None) => {
                let model_a = Album::from(aa);
                diffs.push(format!(
                    "- REMOVED ALBUM {apid:016X}: title={:?} artist={:?} album_artist={:?}",
                    model_a.title, model_a.artist, model_a.album_artist
                ));
            }
            (Some(&aa), Some(&ab)) => {
                let off_diffs = diff_4byte_words(&aa.header, &ab.header, &[8]);
                let pid = PersistentId::new(apid);
                let hl = match (
                    rows_a.and_then(|m| m.albums.get(&pid)),
                    rows_b.and_then(|m| m.albums.get(&pid)),
                ) {
                    (Some(ra), Some(rb)) => diff_export_rows(ra, rb),
                    _ => Vec::new(),
                };
                if !off_diffs.is_empty() || !hl.is_empty() {
                    let title = Album::from(ab).title;
                    diffs.push(format!(
                        "~ CHANGED ALBUM {apid:016X} ({title:?}): offsets={off_diffs:?} fields={hl:?}"
                    ));
                }
            }
            (None, None) => {}
        }
    }
    diffs
}

fn diff_artists(
    left_artists: &HashMap<u64, &ArtistItem>,
    right_artists: &HashMap<u64, &ArtistItem>,
    rows_a: Option<&ExportRowMaps<'_>>,
    rows_b: Option<&ExportRowMaps<'_>>,
) -> Vec<String> {
    let mut diffs = Vec::new();
    let all_ids: BTreeSet<u64> = left_artists.keys().chain(right_artists.keys()).copied().collect();
    for rpid in all_ids {
        match (left_artists.get(&rpid), right_artists.get(&rpid)) {
            (None, Some(&rb)) => {
                let model_b = Artist::from(rb);
                diffs.push(format!(
                    "+ ADDED ARTIST {rpid:016X}: name={:?} sort_name={:?}",
                    model_b.name, model_b.sort_name
                ));
            }
            (Some(&ra), None) => {
                let model_a = Artist::from(ra);
                diffs.push(format!(
                    "- REMOVED ARTIST {rpid:016X}: name={:?} sort_name={:?}",
                    model_a.name, model_a.sort_name
                ));
            }
            (Some(&ra), Some(&rb)) => {
                let off_diffs = diff_4byte_words(&ra.header, &rb.header, &[8]);
                let pid = PersistentId::new(rpid);
                let hl = match (
                    rows_a.and_then(|m| m.artists.get(&pid)),
                    rows_b.and_then(|m| m.artists.get(&pid)),
                ) {
                    (Some(ea), Some(eb)) => diff_export_rows(ea, eb),
                    _ => Vec::new(),
                };
                if !off_diffs.is_empty() || !hl.is_empty() {
                    let name = Artist::from(rb).name;
                    diffs.push(format!(
                        "~ CHANGED ARTIST {rpid:016X} ({name:?}): offsets={off_diffs:?} fields={hl:?}"
                    ));
                }
            }
            (None, None) => {}
        }
    }
    diffs
}

fn diff_playlists(
    playlists_a: &HashMap<u64, &PlaylistItem>,
    playlists_b: &HashMap<u64, &PlaylistItem>,
    rows_a: Option<&ExportRowMaps<'_>>,
    rows_b: Option<&ExportRowMaps<'_>>,
) -> Vec<String> {
    let mut diffs = Vec::new();
    let all_ids: BTreeSet<u64> = playlists_a.keys().chain(playlists_b.keys()).copied().collect();
    for ppid in all_ids {
        match (playlists_a.get(&ppid), playlists_b.get(&ppid)) {
            (None, Some(&pl_b)) => diffs.push(format_added_playlist(ppid, pl_b)),
            (Some(&pl_a), None) => {
                let mod_a = Playlist::from(pl_a);
                diffs.push(format!(
                    "- REMOVED PLAYLIST {ppid:016X} ({:?}): parent={:?} kind={:?} tracks={}",
                    mod_a.name, mod_a.parent_persistent_id, mod_a.kind, mod_a.declared_track_count
                ));
            }
            (Some(&pl_a), Some(&pl_b)) => {
                let pid = PersistentId::new(ppid);
                let hl = match (
                    rows_a.and_then(|m| m.playlists.get(&pid)),
                    rows_b.and_then(|m| m.playlists.get(&pid)),
                ) {
                    (Some(ea), Some(eb)) => diff_export_rows(ea, eb),
                    _ => Vec::new(),
                };
                if let Some(msg) = diff_changed_playlist(ppid, pl_a, pl_b, &hl) {
                    diffs.push(msg);
                }
            }
            (None, None) => {}
        }
    }
    diffs
}

fn diff_changed_playlist(
    ppid: u64,
    pl_a: &PlaylistItem,
    pl_b: &PlaylistItem,
    hl_changes: &[String],
) -> Option<String> {
    // Zero `global_counter` (unaligned bytes 26..30, straddling 4-byte words 24 and 28)
    // so changes to it are ignored without masking `date_created` (22..26) or `playlist_persistent_id` (30..38).
    let mut hdr_a = pl_a.header.clone();
    let mut hdr_b = pl_b.header.clone();
    hdr_a.global_counter = 0;
    hdr_b.global_counter = 0;
    let off_diffs = diff_4byte_words(&hdr_a, &hdr_b, &[8, 16]);
    let mod_a = Playlist::from(pl_a);
    let mod_b = Playlist::from(pl_b);
    let mut boma_diffs = Vec::new();
    if pl_a.bomas.len() != pl_b.bomas.len() {
        boma_diffs.push(format!("boma_count: {}->{}", pl_a.bomas.len(), pl_b.bomas.len()));
    }
    boma_diffs.extend(diff_boma_lists("", &pl_a.bomas, &pl_b.bomas, true, false));
    if mod_a.track_persistent_ids != mod_b.track_persistent_ids {
        boma_diffs.push(format_playlist_track_diff(
            &mod_a.track_persistent_ids,
            &mod_b.track_persistent_ids,
        ));
    }
    if !off_diffs.is_empty() || !boma_diffs.is_empty() || !hl_changes.is_empty() {
        return Some(format!(
            "~ CHANGED PLAYLIST {ppid:016X} ({:?}): offsets={off_diffs:?} fields={hl_changes:?} boma_diffs={boma_diffs:?}",
            mod_b.name
        ));
    }
    None
}

fn format_playlist_track_diff(left: &[PersistentId], right: &[PersistentId]) -> String {
    let set_a: HashSet<PersistentId> = left.iter().copied().collect();
    let set_b: HashSet<PersistentId> = right.iter().copied().collect();
    let added: Vec<String> = set_b.difference(&set_a).take(20).map(ToString::to_string).collect();
    let removed: Vec<String> = set_a.difference(&set_b).take(20).map(ToString::to_string).collect();
    format!(
        "track_pids changed ({} -> {}, +{}={added:?}, -{}={removed:?})",
        left.len(),
        right.len(),
        set_b.difference(&set_a).count(),
        set_a.difference(&set_b).count(),
    )
}

fn format_added_playlist(ppid: u64, pl_b: &PlaylistItem) -> String {
    let mod_b = Playlist::from(pl_b);
    let hdr_bytes = serialize_le(&pl_b.header);
    let mut extra_info = String::new();
    let nonzero_hdr: Vec<String> = hdr_bytes
        .iter()
        .enumerate()
        .filter(|&(idx, &b)| b != 0 && !(0..38).contains(&idx))
        .map(|(idx, &b)| format!("{idx}:0x{b:02X}"))
        .collect();
    let _ = write!(extra_info, "\n      nonzero_hdr(>37)=[{}]", nonzero_hdr.join(", "));
    for boma in &pl_b.bomas {
        append_added_boma_info(&mut extra_info, boma);
    }
    format!(
        "+ ADDED PLAYLIST {ppid:016X} ({:?}): parent={:?} is_folder={} is_smart={} tracks={} share={} fav={:?} desc={:?}{extra_info}",
        mod_b.name,
        mod_b.parent_persistent_id,
        mod_b.is_folder,
        mod_b.is_smart,
        mod_b.declared_track_count,
        mod_b.share_mode.raw(),
        mod_b.suggestion_flag,
        mod_b.description
    )
}

fn append_smart_rules_info(out: &mut String, subtype: u32, rules: &musicdb::sections::SlstSection) {
    let _ = write!(
        out,
        "\n      [SmartPlaylistRules 0x{subtype:04X}]: unk_4=0x{:08X} rule_count={} conjunction={}",
        rules.unk_4, rules.rule_count, rules.conjunction
    );
    for (ri, rule) in rules.rules.iter().enumerate() {
        let _ = write!(
            out,
            "\n        Rule #{:02}: field=0x{:02X} ({}: {}) cmp=0x{:08X} ({}) nested=0x{:08X} unk_44=0x{:X} unk_48=0x{:X} child={:?}",
            ri + 1,
            rule.field_id,
            rule.field_id,
            rule.field_name(),
            rule.comparison_method,
            rule.comparison_description(),
            rule.is_nested_rule_group,
            rule.unk_44,
            rule.unk_48,
            rule.child
        );
    }
}

fn append_added_boma_info(out: &mut String, boma: &BomaSection) {
    match &boma.payload {
        BomaPayload::SmartPlaylistRules(rules) => {
            append_smart_rules_info(out, boma.subtype, rules);
        }
        BomaPayload::SmartPlaylistOptions(opts) => {
            let raw_hex = hex::encode(serialize_le(opts.as_ref()));
            let _ = write!(
                out,
                "\n      [SmartPlaylistOptions 0x{:04X}]: live={} match_rules={} limit={} unit={} ({}) select_method=0x{:02X} ({}: {}) limit_count={} only_checked={} negate_select={} raw_hex={raw_hex}",
                boma.subtype,
                opts.checkbox_live_updating,
                opts.checkbox_enable_matching_rules,
                opts.checkbox_enable_limit,
                opts.limit_unit,
                opts.limit_unit_name(),
                opts.limit_selection_method,
                opts.limit_selection_method,
                opts.selection_method_name(),
                opts.limit_count,
                opts.checkbox_match_only_checked_items,
                opts.negate_limit_selection_method,
            );
        }
        BomaPayload::StringSection(_)
        | BomaPayload::RawStringUtf8 { .. }
        | BomaPayload::RawStringUtf16Le { .. } => {
            let _ = write!(
                out,
                "\n      [boma 0x{:04X} ({})]: {:?}",
                boma.subtype,
                boma.subtype_name(),
                boma.decode_text()
            );
        }
        BomaPayload::PlaylistItem(ipfa) => {
            let _ = write!(
                out,
                "\n      [ipfa 0x{:04X}]: item_pid={:016X} track_pid={:016X}",
                boma.subtype, ipfa.item_persistent_id, ipfa.track_persistent_id
            );
        }
        BomaPayload::PlaylistItemCompact(ipfa) => {
            let _ = write!(
                out,
                "\n      [IPfa 0x{:04X}]: item_pid={:016X} track_pid={:016X}",
                boma.subtype, ipfa.item_persistent_id, ipfa.track_persistent_id
            );
        }
        BomaPayload::BinaryPlist { raw_bytes } | BomaPayload::Unknown { raw_bytes } => {
            let _ = write!(
                out,
                "\n      [boma 0x{:04X} ({})]: len={} hex={}",
                boma.subtype,
                boma.subtype_name(),
                raw_bytes.len(),
                hex::encode(raw_bytes)
            );
        }
        BomaPayload::Book { extracted_path, .. } => {
            let _ = write!(
                out,
                "\n      [boma 0x{:04X} ({})]: book_path={extracted_path:?}",
                boma.subtype,
                boma.subtype_name()
            );
        }
        BomaPayload::TrackNumerics(_)
        | BomaPayload::TrackPlaysSkips(_)
        | BomaPayload::VideoInfo(_) => {
            let _ = write!(out, "\n      [boma 0x{:04X} ({})]", boma.subtype, boma.subtype_name());
        }
        other => unreachable!("unhandled BomaPayload variant in diff: {other:?}"),
    }
}

struct TrackDiffAccumulator {
    common_tracks: usize,
    added_tracks: Vec<String>,
    removed_tracks: Vec<String>,
    itma_freq: BTreeMap<usize, usize>,
    numerics_freq: BTreeMap<usize, usize>,
    samples: Vec<TrackDiffSample>,
}

fn diff_tracks(
    tracks_a: &HashMap<u64, &TrackItem>,
    tracks_b: &HashMap<u64, &TrackItem>,
    rows_a: Option<&ExportRowMaps<'_>>,
    rows_b: Option<&ExportRowMaps<'_>>,
) -> TrackDiffAccumulator {
    let mut acc = TrackDiffAccumulator {
        common_tracks: 0,
        added_tracks: Vec::new(),
        removed_tracks: Vec::new(),
        itma_freq: BTreeMap::new(),
        numerics_freq: BTreeMap::new(),
        samples: Vec::new(),
    };

    let all_pids: BTreeSet<u64> = tracks_a.keys().chain(tracks_b.keys()).copied().collect();
    for pid in all_pids {
        match (tracks_a.get(&pid), tracks_b.get(&pid)) {
            (None, Some(&itma_b)) => {
                let tb = Track::from(itma_b);
                acc.added_tracks
                    .push(format!("{} ({:?} - {:?})", tb.persistent_id, tb.artist, tb.title));
            }
            (Some(&itma_a), None) => {
                let ta = Track::from(itma_a);
                acc.removed_tracks
                    .push(format!("{} ({:?} - {:?})", ta.persistent_id, ta.artist, ta.title));
            }
            (Some(&itma_a), Some(&itma_b)) => {
                acc.common_tracks += 1;
                let tpid = PersistentId::new(pid);
                let left_row = rows_a.and_then(|m| m.tracks.get(&tpid).copied());
                let right_row = rows_b.and_then(|m| m.tracks.get(&tpid).copied());
                diff_common_track(itma_a, itma_b, left_row, right_row, &mut acc);
            }
            (None, None) => {}
        }
    }

    acc.added_tracks.truncate(50);
    acc.removed_tracks.truncate(50);
    acc
}

fn diff_common_track(
    itma_a: &TrackItem,
    itma_b: &TrackItem,
    row_a: Option<&TrackRow<'_>>,
    row_b: Option<&TrackRow<'_>>,
    acc: &mut TrackDiffAccumulator,
) {
    let mut itma_changed = Vec::new();
    let mut non_sort_itma_changed = false;
    for (off, va, vb) in diff_4byte_words(&itma_a.header, &itma_b.header, &[]) {
        *acc.itma_freq.entry(off).or_insert(0) += 1;
        if off != 24 {
            itma_changed.push((off, va, vb));
            if !(280..308).contains(&off) {
                non_sort_itma_changed = true;
            }
        }
    }

    let numerics_changed = diff_track_numerics(itma_a, itma_b, &mut acc.numerics_freq);
    let ps_a = itma_a.bomas.iter().find_map(|b| match &b.payload {
        BomaPayload::TrackPlaysSkips(ps) => Some(ps),
        _ => None,
    });
    let ps_b = itma_b.bomas.iter().find_map(|b| match &b.payload {
        BomaPayload::TrackPlaysSkips(ps) => Some(ps),
        _ => None,
    });
    let plays_skips_changed = match (ps_a, ps_b) {
        (Some(pa), Some(pb)) => diff_4byte_words(pa, pb, &[]),
        _ => Vec::new(),
    };

    let mut hl_changes = match (row_a, row_b) {
        (Some(ra), Some(rb)) => diff_export_rows(ra, rb),
        _ => Vec::new(),
    };
    let subs_a: Vec<u32> = itma_a.bomas.iter().map(|b| b.subtype).collect();
    let subs_b: Vec<u32> = itma_b.bomas.iter().map(|b| b.subtype).collect();
    if subs_a != subs_b {
        hl_changes.push(format!("boma_subtypes: {subs_a:04X?} -> {subs_b:04X?}"));
    }

    if (!hl_changes.is_empty()
        || non_sort_itma_changed
        || !numerics_changed.is_empty()
        || !plays_skips_changed.is_empty())
        && acc.samples.len() < 100
    {
        let (title, artist) = if let Some(rb) = row_b {
            (rb.title.map(str::to_owned), rb.artist.map(str::to_owned))
        } else {
            let tb = Track::from(itma_b);
            (tb.title, tb.artist)
        };
        acc.samples.push(TrackDiffSample {
            persistent_id: PersistentId::new(itma_a.header.track_persistent_id).to_string(),
            title,
            artist,
            high_level_changes: hl_changes,
            itma_changed_4byte_offsets: itma_changed,
            numerics_changed_4byte_offsets: numerics_changed,
            plays_skips_changed_4byte_offsets: plays_skips_changed,
        });
    }
}

fn collect_track_numerics(item: &TrackItem) -> Vec<&TrackNumerics> {
    item.bomas
        .iter()
        .filter_map(|b| match &b.payload {
            BomaPayload::TrackNumerics(n) => Some(n.as_ref()),
            _ => None,
        })
        .collect()
}

fn diff_track_numerics(
    itma_a: &TrackItem,
    itma_b: &TrackItem,
    freq: &mut BTreeMap<usize, usize>,
) -> Vec<(usize, u32, u32)> {
    let nums_a = collect_track_numerics(itma_a);
    let nums_b = collect_track_numerics(itma_b);
    let mut out = Vec::new();
    for (idx, (na, nb)) in nums_a.iter().zip(nums_b.iter()).enumerate() {
        for (off, va, vb) in diff_4byte_words(*na, *nb, &[]) {
            *freq.entry(off).or_insert(0) += 1;
            if off != 0 {
                out.push((idx * 1000 + off, va, vb));
            }
        }
    }
    out
}

impl LibraryDiffReport {
    fn fmt_headers_and_counts(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if !self.hfma_changed_4byte_offsets.is_empty() {
            writeln!(f, "\nhfma (outer header) 4-byte changes:")?;
            for (off, va, vb) in &self.hfma_changed_4byte_offsets {
                writeln!(
                    f,
                    "  offset {:>3}..{:>3}: 0x{va:08X} ({va}) -> 0x{vb:08X} ({vb})",
                    off,
                    off + 4
                )?;
            }
        }
        if !self.inner_hfma_changed_4byte_offsets.is_empty() {
            writeln!(f, "\nhfma (inner header) 4-byte changes:")?;
            for (off, va, vb) in &self.inner_hfma_changed_4byte_offsets {
                writeln!(
                    f,
                    "  offset {:>3}..{:>3}: 0x{va:08X} ({va}) -> 0x{vb:08X} ({vb})",
                    off,
                    off + 4
                )?;
            }
        }
        if self.hsma_10_hex_a == self.hsma_10_hex_b {
            writeln!(f, "\nhsma subtype 10 UNCHANGED ({:?})", self.hsma_10_hex_a)?;
        } else {
            writeln!(
                f,
                "\nhsma subtype 10 CHANGED:\n  A: {:?}\n  B: {:?}",
                self.hsma_10_hex_a, self.hsma_10_hex_b
            )?;
        }
        if !self.plma_changed_4byte_offsets.is_empty() || !self.plma_boma_changes.is_empty() {
            writeln!(f, "\nplma (LibraryMaster) changes:")?;
            for (off, va, vb) in &self.plma_changed_4byte_offsets {
                writeln!(
                    f,
                    "  offset {:>3}..{:>3}: 0x{va:08X} ({va}) -> 0x{vb:08X} ({vb})",
                    off,
                    off + 4
                )?;
            }
            for bc in &self.plma_boma_changes {
                writeln!(f, "  * {bc}")?;
            }
        }
        if !self.section_diffs.is_empty() {
            writeln!(f, "\nOther section changes ({}):", self.section_diffs.len())?;
            for sd in &self.section_diffs {
                writeln!(f, "  {sd}")?;
            }
        }
        writeln!(
            f,
            "\nTracks in A: {}, Tracks in B: {}, Common: {}",
            self.tracks_in_a, self.tracks_in_b, self.common_tracks
        )?;
        if !self.added_tracks.is_empty() {
            writeln!(f, "Added tracks: {}", self.added_tracks.len())?;
            for t in self.added_tracks.iter().take(10) {
                writeln!(f, "  + {t}")?;
            }
        }
        if !self.removed_tracks.is_empty() {
            writeln!(f, "Removed tracks: {}", self.removed_tracks.len())?;
            for t in self.removed_tracks.iter().take(10) {
                writeln!(f, "  - {t}")?;
            }
        }
        Ok(())
    }

    fn fmt_entities(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "\nitma 4-byte offsets that changed across common tracks:")?;
        for (off, cnt) in &self.itma_offset_change_frequencies {
            writeln!(f, "  offset {:>3}..{:>3}: changed in {cnt} tracks", off, off + 4)?;
        }
        writeln!(
            f,
            "\nTrackNumerics (boma 0x01) 4-byte offsets that changed across common tracks:"
        )?;
        for (off, cnt) in &self.track_numerics_offset_change_frequencies {
            writeln!(f, "  offset {:>3}..{:>3}: changed in {cnt} tracks", off, off + 4)?;
        }
        if !self.sample_track_diffs.is_empty() {
            writeln!(f, "\nDetailed Track Diffs ({} tracks):", self.sample_track_diffs.len())?;
            for td in &self.sample_track_diffs {
                writeln!(f, "  [Track {}] {:?} - {:?}", td.persistent_id, td.artist, td.title)?;
                for hl in &td.high_level_changes {
                    writeln!(f, "    hl: {hl}")?;
                }
                for (off, va, vb) in &td.itma_changed_4byte_offsets {
                    writeln!(
                        f,
                        "    itma {:>3}..{:>3}: 0x{va:08X} ({va}) -> 0x{vb:08X} ({vb})",
                        off,
                        off + 4
                    )?;
                }
                for (off, va, vb) in &td.numerics_changed_4byte_offsets {
                    writeln!(
                        f,
                        "    num  {:>3}..{:>3}: 0x{va:08X} ({va}) -> 0x{vb:08X} ({vb})",
                        off,
                        off + 4
                    )?;
                }
                for (off, va, vb) in &td.plays_skips_changed_4byte_offsets {
                    writeln!(
                        f,
                        "    ps   {:>3}..{:>3}: 0x{va:08X} ({va}) -> 0x{vb:08X} ({vb})",
                        off,
                        off + 4
                    )?;
                }
            }
        }
        if !self.album_diffs.is_empty() {
            writeln!(f, "\nAlbum (iama) Diffs ({}):", self.album_diffs.len())?;
            for ad in &self.album_diffs {
                writeln!(f, "  {ad}")?;
            }
        }
        if !self.artist_diffs.is_empty() {
            writeln!(f, "\nArtist (iAma) Diffs ({}):", self.artist_diffs.len())?;
            for rd in &self.artist_diffs {
                writeln!(f, "  {rd}")?;
            }
        }
        if !self.playlist_diffs.is_empty() {
            writeln!(f, "\nPlaylist (lpma) Diffs ({}):", self.playlist_diffs.len())?;
            for pd in &self.playlist_diffs {
                writeln!(f, "  {pd}")?;
            }
        }
        Ok(())
    }
}

impl fmt::Display for LibraryDiffReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.fmt_headers_and_counts(f)?;
        self.fmt_entities(f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use binrw::BinRead;
    use musicdb::AppleTimestamp;
    use std::io::Cursor;

    fn make_raw_boma(subtype: u32, payload: &[u8]) -> BomaSection {
        let total_size = 20 + u32::try_from(payload.len()).unwrap();
        let mut buf = Vec::with_capacity(20 + payload.len());
        buf.extend_from_slice(b"boma");
        buf.extend_from_slice(&20u32.to_le_bytes());
        buf.extend_from_slice(&total_size.to_le_bytes());
        buf.extend_from_slice(&subtype.to_le_bytes());
        buf.extend_from_slice(&[0u8; 4]);
        buf.extend_from_slice(payload);
        BomaSection::read_le(&mut Cursor::new(buf)).expect("parse synthetic boma")
    }

    fn make_playlist_item(
        pid: u64,
        date_created: u32,
        global_counter: u32,
        bomas: Vec<BomaSection>,
    ) -> PlaylistItem {
        let mut buf = vec![0u8; 324];
        buf[0..4].copy_from_slice(b"lpma");
        buf[4..8].copy_from_slice(&324u32.to_le_bytes());
        buf[8..12].copy_from_slice(&324u32.to_le_bytes());
        let mut item = PlaylistItem::read_le(&mut Cursor::new(buf)).expect("parse synthetic lpma");
        item.header.playlist_persistent_id = pid;
        item.header.date_created = AppleTimestamp::new(date_created);
        item.header.global_counter = global_counter;
        item.bomas = bomas;
        item
    }

    #[test]
    fn diff_reports_removed_bomas_multi_boma_pairing_and_lpma_unaligned_fields() {
        // 1. diff_plma reports removed bomas and multi-boma same-subtype differences
        let mut plma_a = LibraryMasterSection::default();
        plma_a.bomas.push(make_raw_boma(0x01F6, &[1, 2, 3, 4]));
        plma_a.bomas.push(make_raw_boma(0x01FF, &[0xAA, 0xBB]));
        let mut plma_b = LibraryMasterSection::default();
        plma_b.bomas.push(make_raw_boma(0x01FF, &[0xAA, 0xBB]));
        plma_b.bomas.push(make_raw_boma(0x01FF, &[0xCC, 0xDD]));
        let (_, plma_boma_changes) = diff_plma(Some(&plma_a), Some(&plma_b));
        assert!(
            plma_boma_changes
                .iter()
                .any(|m| m.contains("0x01F6") && m.contains("removed")),
            "expected removed plma boma to be reported, got {plma_boma_changes:?}"
        );
        assert!(
            plma_boma_changes
                .iter()
                .any(|m| m.contains("0x01FF") && m.contains("changed") && m.contains("ccdd")),
            "expected multi-boma 0x01FF change to be reported, got {plma_boma_changes:?}"
        );

        // 2. diff_changed_playlist reports bomas removed from A -> B and ignores global_counter
        let pl_a = make_playlist_item(
            0x2112,
            0x0001_0002,
            0x0003_0004,
            vec![make_raw_boma(0x00CD, b"rush-playlist-cloud")],
        );
        let pl_b = make_playlist_item(0x2112, 0x0001_0002, 0x0005_0006, Vec::new());
        let msg = diff_changed_playlist(0x2112, &pl_a, &pl_b, &[]).expect("playlist changed");
        assert!(
            msg.contains("0x00CD") && msg.contains("removed"),
            "expected removed playlist boma 0x00CD in: {msg}"
        );
        assert!(
            msg.contains("offsets=[]"),
            "changing only global_counter should not report word 24/28 diffs, got: {msg}"
        );

        // 3. Changing date_created upper 16 bits (bytes 24..26) must still be reported
        let pl_c = make_playlist_item(0x2112, 0x0002_0002, 0x0003_0004, Vec::new());
        let pl_d = make_playlist_item(0x2112, 0x0001_0002, 0x0003_0004, Vec::new());
        let date_msg =
            diff_changed_playlist(0x2112, &pl_d, &pl_c, &[]).expect("date_created changed");
        assert!(
            date_msg.contains("(24,"),
            "expected word 24 diff for date_created change, got: {date_msg}"
        );
    }

    #[test]
    fn diff_trailer_hex_does_not_duplicate_signature() {
        let mut trailer_a = vec![0xA5u8; 65];
        trailer_a[0..4].copy_from_slice(&[0x3F, 0x26, 0x05, 0xDA]);
        let mut trailer_b = vec![0x5Au8; 65];
        trailer_b[0..4].copy_from_slice(&[0x19, 0x81, 0x21, 0x12]);

        let make_raw = |trailer: &[u8]| {
            let hfma_size = 160u32;
            let hsma_header_size = 56u32;
            let hsma_total = hsma_header_size + u32::try_from(trailer.len()).unwrap();
            let file_size = hfma_size + hsma_total;

            let mut buf = vec![0u8; hfma_size as usize];
            buf[0..4].copy_from_slice(b"hfma");
            buf[4..8].copy_from_slice(&hfma_size.to_le_bytes());
            buf[8..12].copy_from_slice(&file_size.to_le_bytes());
            buf[12..14].copy_from_slice(&22u16.to_le_bytes());

            let mut hsma = vec![0u8; hsma_header_size as usize];
            hsma[0..4].copy_from_slice(b"hsma");
            hsma[4..8].copy_from_slice(&hsma_header_size.to_le_bytes());
            hsma[8..12].copy_from_slice(&hsma_total.to_le_bytes());
            hsma[12..16].copy_from_slice(&u32::from(SectionKind::Trailer).to_le_bytes());
            buf.extend_from_slice(&hsma);
            buf.extend_from_slice(trailer);

            RawLibraryFile::from_raw_bytes(&buf).expect("parse synthetic trailer library")
        };

        let report = diff_libraries(&make_raw(&trailer_a), &make_raw(&trailer_b));
        assert_eq!(
            report.hsma_10_hex_a.as_deref(),
            Some(hex::encode(&trailer_a).as_str()),
            "hsma_10_hex_a must be exact 65-byte (130-hex-char) trailer without duplicating signature"
        );
        assert_eq!(
            report.hsma_10_hex_b.as_deref(),
            Some(hex::encode(&trailer_b).as_str()),
            "hsma_10_hex_b must be exact 65-byte (130-hex-char) trailer without duplicating signature"
        );
    }

    #[test]
    fn diff_reports_added_removed_artists_and_trailing_bytes() {
        let make_minimal = |trailing: &[u8]| {
            let mut buf = vec![0u8; 160];
            buf[0..4].copy_from_slice(b"hfma");
            buf[4..8].copy_from_slice(&160u32.to_le_bytes());
            buf[8..12].copy_from_slice(&160u32.to_le_bytes());
            buf[12..14].copy_from_slice(&23u16.to_le_bytes());
            buf.extend_from_slice(trailing);
            RawLibraryFile::from_raw_bytes(&buf).expect("parse minimal library")
        };

        let raw_a = make_minimal(&[]);
        let raw_b = make_minimal(&[0xDE, 0xAD]);
        let report = diff_libraries(&raw_a, &raw_b);
        assert!(
            report
                .section_diffs
                .iter()
                .any(|s| s.contains("trailing_bytes") && s.contains("dead")),
            "expected trailing_bytes diff, got {:?}",
            report.section_diffs
        );
        assert_eq!(diff_libraries(&raw_b, &raw_b).section_diffs, Vec::<String>::new());

        let mut artist_left = ArtistItem::default();
        artist_left.header.artist_persistent_id = 0x1111;
        let mut artist_right = ArtistItem::default();
        artist_right.header.artist_persistent_id = 0x2222;
        let mut left_map = HashMap::new();
        left_map.insert(0x1111, &artist_left);
        let mut right_map = HashMap::new();
        right_map.insert(0x2222, &artist_right);
        let artist_diffs = diff_artists(&left_map, &right_map, None, None);
        assert!(artist_diffs.iter().any(|d| d.starts_with("- REMOVED ARTIST")));
        assert!(artist_diffs.iter().any(|d| d.starts_with("+ ADDED ARTIST")));
    }
}
