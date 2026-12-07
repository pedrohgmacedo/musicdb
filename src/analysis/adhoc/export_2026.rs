//! Ad-hoc probe correlating `Library.musicdb` against Apple Data Export 2026 JSON files.
//!
//! Runs five focused checks against a decrypted `RawLibraryFile` and an extracted
//! `Apple Music Activity` directory (`Apple Music Library {Playlists,Albums,Artists}.json`):
//! 1. `lpma[324..328]` (`date_suggestion_flag_modified`) vs `suggestion_flag`, `date_added`,
//!    and server `Favorite Date - Playlist`.
//! 2. Exact 1:1 album (`iama`) join via `boma 0x0133` (`CloudAlbumId`), validating
//!    `playlist_only`, `first_track_persistent_id`, `suggestion_flag`, and `date_suggestion_flag_modified`.
//! 3. Exact 1:1 artist (`iAma`) join via `boma 0x0193` (`CloudArtistId`), validating
//!    `playlist_only`, `suggestion_flag`, and `date_suggestion_flag_modified`.
//! 4. `itma[228..236]` (`itunes_store_matched_id`) namespace partition check.
//! 5. Optional multi-snapshot timeline across `--extra` `.musicdb` files for `plma.unk_136`,
//!    `Trailer`, and `lpma[324..328]` transitions.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use jiff::Timestamp;
use musicdb::sections::{
    AlbumListSection, AppleTimestamp, ArtistListSection, BomaSection, HsmaChild,
    LibraryMasterSection, PlaylistListSection, RawLibraryFile, SectionKind, TrackListSection,
};
use serde::Deserialize;

#[derive(Deserialize)]
struct ExportPlaylist {
    #[serde(rename = "Container Identifier")]
    container_id: u64,
    #[serde(rename = "Container Type")]
    container_type: Option<String>,
    #[serde(rename = "Title")]
    title: Option<String>,
    #[serde(rename = "Favorite Status - Playlist")]
    favorite_status: Option<bool>,
    #[serde(rename = "Favorite Date - Playlist")]
    favorite_date: Option<String>,
    #[serde(rename = "Added Date")]
    added_date: Option<String>,
    #[serde(rename = "Playlist Items Modified Date")]
    items_mod_date: Option<String>,
    #[serde(rename = "Name or Description Modified Date")]
    name_mod_date: Option<String>,
}

#[derive(Deserialize)]
struct ExportAlbum {
    #[serde(rename = "Album ID")]
    album_id: String,
    #[serde(rename = "Date Created")]
    date_created: Option<String>,
    #[serde(rename = "Favorite Album - Status")]
    favorite_status: Option<bool>,
    #[serde(rename = "Favorite Album - Date")]
    favorite_date: Option<String>,
    #[serde(rename = "Visible")]
    visible: bool,
}

#[derive(Deserialize)]
struct ExportArtist {
    #[serde(rename = "Artist Identifier")]
    artist_id: String,
    #[serde(rename = "Favorite Artist - Status")]
    favorite_status: Option<bool>,
    #[serde(rename = "Favorite Artist - Date")]
    favorite_date: Option<String>,
    #[serde(rename = "Visible")]
    visible: bool,
}

fn fmt_ts(ts: AppleTimestamp) -> String {
    match ts.to_utc() {
        Some(t) => t.to_string(),
        None => format!("raw({})", ts.0),
    }
}

fn parse_iso_apple(iso: &str) -> Option<u32> {
    let ts: Timestamp = iso.parse().ok()?;
    let apple = ts.as_second().checked_add(2_082_844_800)?;
    u32::try_from(apple).ok()
}

fn first_string(bomas: &[BomaSection], subtype: u32) -> String {
    bomas
        .iter()
        .find(|b| b.subtype == subtype)
        .and_then(BomaSection::decode_text)
        .unwrap_or_default()
}

fn playlist_list(raw: &RawLibraryFile) -> Option<&PlaylistListSection> {
    raw.sections.iter().find_map(|s| match &s.child {
        HsmaChild::PlaylistList(p) => Some(p),
        _ => None,
    })
}

fn album_list(raw: &RawLibraryFile) -> Option<&AlbumListSection> {
    raw.sections.iter().find_map(|s| match &s.child {
        HsmaChild::AlbumList(a) => Some(a),
        _ => None,
    })
}

fn artist_list(raw: &RawLibraryFile) -> Option<&ArtistListSection> {
    raw.sections.iter().find_map(|s| match &s.child {
        HsmaChild::ArtistList(a) => Some(a),
        _ => None,
    })
}

fn track_list(raw: &RawLibraryFile) -> Option<&TrackListSection> {
    raw.sections.iter().find_map(|s| match &s.child {
        HsmaChild::TrackList(t) => Some(t),
        _ => None,
    })
}

fn library_master(raw: &RawLibraryFile) -> Option<&LibraryMasterSection> {
    raw.sections.iter().find_map(|s| match &s.child {
        HsmaChild::LibraryMaster(m) => Some(m),
        _ => None,
    })
}

fn scan_u32_timestamp_hits(
    bytes: &[u8],
    base_offset: usize,
    target_apple: u32,
) -> Vec<(usize, i64)> {
    let mut hits = Vec::new();
    for (i, window) in bytes.windows(4).enumerate() {
        let Ok(arr) = <[u8; 4]>::try_from(window) else {
            continue;
        };
        let val = u32::from_le_bytes(arr);
        let diff = i64::from(val) - i64::from(target_apple);
        if diff.abs() <= 3600 {
            hits.push((base_offset + i, diff));
        }
    }
    hits
}

fn inspect_playlists(raw: &RawLibraryFile, exp_playlists: &[ExportPlaylist]) {
    println!("=== 1. PLAYLISTS lpma[324..328] & UNKNOWN TIMESTAMP SCAN ===");
    let pl_by_id: HashMap<u64, &ExportPlaylist> =
        exp_playlists.iter().map(|p| (p.container_id, p)).collect();

    let mut by_sugg: BTreeMap<(u16, bool), usize> = BTreeMap::new();
    let mut by_day: BTreeMap<String, usize> = BTreeMap::new();
    let mut eq_cloud_pub = 0usize;
    let mut eq_mod = 0usize;
    let mut eq_added = 0usize;
    let mut nonzero = 0usize;

    if let Some(pls) = playlist_list(raw) {
        for pl in &pls.playlists {
            let h = &pl.header;
            let name = first_string(&pl.bomas, 0xC8);
            let ts324 = h.date_suggestion_flag_modified.unwrap_or(AppleTimestamp(0));
            let added = h.date_added.unwrap_or(AppleTimestamp(0));
            *by_sugg.entry((h.suggestion_flag, ts324.0 > 2)).or_default() += 1;

            if ts324.0 > 2 {
                nonzero += 1;
                let day: String = fmt_ts(ts324).chars().take(10).collect();
                *by_day.entry(day).or_default() += 1;
                eq_cloud_pub += usize::from(ts324 == h.date_cloud_published);
                eq_mod += usize::from(ts324 == h.date_modified);
                eq_added += usize::from(ts324 == added);
            }

            if let Some(ep) = pl_by_id.get(&h.cloud_playlist_saga_id_1)
                && ep.favorite_date.is_some()
            {
                let mut hits = Vec::new();
                if let Some(target) = ep.favorite_date.as_deref().and_then(parse_iso_apple) {
                    hits.extend(scan_u32_timestamp_hits(h.unk_58_70.as_ref(), 58, target));
                    hits.extend(scan_u32_timestamp_hits(h.unk_82_138.as_ref(), 82, target));
                    hits.extend(scan_u32_timestamp_hits(h.unk_142_174.as_ref(), 142, target));
                    hits.extend(scan_u32_timestamp_hits(h.unk_225_256.as_ref(), 225, target));
                    if let Some(u) = &h.unk_328_340 {
                        hits.extend(scan_u32_timestamp_hits(u.as_ref(), 328, target));
                    }
                    if let Some(u) = &h.unk_348_356 {
                        hits.extend(scan_u32_timestamp_hits(&u.0.to_le_bytes(), 348, target));
                    }
                    if let Some(u) = &h.unk_360_368 {
                        hits.extend(scan_u32_timestamp_hits(&u.0.to_le_bytes(), 360, target));
                    }
                }
                println!(
                    "  fav_dated saga={} title={:?} type={:?} sugg=0x{:04x} lpma324={} added={} cloud_pub={} exp_fav={:?} exp_added={:?} exp_items_mod={:?} exp_name_mod={:?} fav_status={:?} unk_hits={hits:?}",
                    h.cloud_playlist_saga_id_1,
                    ep.title.as_deref().unwrap_or(&name),
                    ep.container_type.as_deref().unwrap_or(""),
                    h.suggestion_flag,
                    fmt_ts(ts324),
                    fmt_ts(added),
                    fmt_ts(h.date_cloud_published),
                    ep.favorite_date,
                    ep.added_date,
                    ep.items_mod_date,
                    ep.name_mod_date,
                    ep.favorite_status,
                );
            }
        }
    }

    println!("  lpma[324..328] (suggestion_flag, is_nonzero_ts): {by_sugg:?}");
    println!(
        "  lpma[324..328] nonzero={nonzero}, eq_cloud_pub={eq_cloud_pub}, eq_mod={eq_mod}, eq_added={eq_added}"
    );
    let mut top_days: Vec<_> = by_day.into_iter().collect();
    top_days.sort_by_key(|a| std::cmp::Reverse(a.1));
    top_days.truncate(10);
    println!("  lpma[324..328] top dates: {top_days:?}");
}

fn inspect_albums(raw: &RawLibraryFile, exp_albums: &[ExportAlbum]) {
    println!("\n=== 2. ALBUMS iama EXACT JOIN BY boma 0x0133 (CloudAlbumId) ===");
    let alb_by_lid: HashMap<&str, &ExportAlbum> = exp_albums
        .iter()
        .map(|a| (a.album_id.as_str(), a))
        .collect();

    let mut alb_track_stats: HashMap<u64, (usize, usize, usize)> = HashMap::new();
    if let Some(tracks) = track_list(raw) {
        for tr in &tracks.tracks {
            let e = alb_track_stats
                .entry(tr.header.album_persistent_id)
                .or_default();
            e.0 += 1;
            e.1 += usize::from(tr.header.downloaded_status == 1);
            e.2 += usize::from(tr.header.playlist_only == 1);
        }
    }

    let mut present = 0usize;
    let mut matched = 0usize;
    let mut vis_matrix: BTreeMap<(bool, u8, bool, bool, bool), usize> = BTreeMap::new();
    let mut fav_sugg: BTreeMap<(bool, u16), usize> = BTreeMap::new();
    let mut fav_diffs: BTreeMap<i64, usize> = BTreeMap::new();
    let mut unk_vs_vis: BTreeMap<(bool, u8, u8, u32), usize> = BTreeMap::new();
    let mut created_eq_sync = 0usize;

    if let Some(albs) = album_list(raw) {
        for alb in &albs.albums {
            let h = &alb.header;
            let lid = first_string(&alb.bomas, 0x0133);
            if !lid.is_empty() {
                present += 1;
            }
            if let Some(ea) = alb_by_lid.get(lid.as_str()) {
                matched += 1;
                let (tot, dl, po_cnt) = alb_track_stats
                    .get(&h.album_persistent_id)
                    .copied()
                    .unwrap_or((0, 0, 0));
                *vis_matrix
                    .entry((
                        ea.visible,
                        h.playlist_only,
                        h.first_track_persistent_id != 0,
                        tot > 0 && po_cnt < tot,
                        dl > 0,
                    ))
                    .or_default() += 1;
                *fav_sugg
                    .entry((ea.favorite_status == Some(true), h.suggestion_flag))
                    .or_default() += 1;
                if let Some(target) = ea.favorite_date.as_deref().and_then(parse_iso_apple)
                    && h.date_suggestion_flag_modified.0 > 2
                {
                    let diff = i64::from(h.date_suggestion_flag_modified.0) - i64::from(target);
                    *fav_diffs.entry(diff).or_default() += 1;
                }
                if let Some(target) = ea.date_created.as_deref().and_then(parse_iso_apple)
                    && h.date_cloud_synced == Some(AppleTimestamp(target))
                {
                    created_eq_sync += 1;
                }
                *unk_vs_vis
                    .entry((ea.visible, h.unk_24.0, h.unk_27.0, h.unk_28.0))
                    .or_default() += 1;
            }
        }
        println!(
            "  iama with boma 0x0133: {present}/{}, matched in Albums.json: {matched}/{}",
            albs.albums.len(),
            exp_albums.len()
        );
    }
    println!("  (Visible, iama.po, has_first_track, has_non_po_track, has_dl_track):");
    for (k, v) in &vis_matrix {
        println!("    {k:?}: {v}");
    }
    println!("  (Favorite Album Status, iama.suggestion_flag): {fav_sugg:?}");
    println!("  Album (date_suggestion_flag_modified - Favorite Album Date): {fav_diffs:?}");
    println!("  Album date_cloud_synced == Date Created: {created_eq_sync}");
    println!("  (Visible, unk_24, unk_27, unk_28): {unk_vs_vis:?}");
}

fn inspect_artists(raw: &RawLibraryFile, exp_artists: &[ExportArtist]) {
    println!("\n=== 3. ARTISTS iAma EXACT JOIN BY boma 0x0193 (CloudArtistId) ===");
    let art_by_rid: HashMap<&str, &ExportArtist> = exp_artists
        .iter()
        .map(|a| (a.artist_id.as_str(), a))
        .collect();

    let mut present = 0usize;
    let mut matched = 0usize;
    let mut vis_po: BTreeMap<(bool, u8), usize> = BTreeMap::new();
    let mut fav_sugg: BTreeMap<(bool, u16), usize> = BTreeMap::new();
    let mut fav_diffs: BTreeMap<i64, usize> = BTreeMap::new();
    let mut unk_vs_vis: BTreeMap<(bool, u8, [u8; 2], u32, u8), usize> = BTreeMap::new();

    if let Some(arts) = artist_list(raw) {
        for art in &arts.artists {
            let h = &art.header;
            let rid = first_string(&art.bomas, 0x0193);
            if !rid.is_empty() {
                present += 1;
            }
            if let Some(ea) = art_by_rid.get(rid.as_str()) {
                matched += 1;
                *vis_po.entry((ea.visible, h.playlist_only)).or_default() += 1;
                *fav_sugg
                    .entry((ea.favorite_status == Some(true), h.suggestion_flag))
                    .or_default() += 1;
                if let Some(target) = ea.favorite_date.as_deref().and_then(parse_iso_apple)
                    && h.date_suggestion_flag_modified.0 > 2
                {
                    let diff = i64::from(h.date_suggestion_flag_modified.0) - i64::from(target);
                    *fav_diffs.entry(diff).or_default() += 1;
                }
                *unk_vs_vis
                    .entry((
                        ea.visible,
                        h.unk_24.0,
                        h.unk_26_28.0,
                        h.unk_28.0,
                        h.unk_103.0,
                    ))
                    .or_default() += 1;
            }
        }
        println!(
            "  iAma with boma 0x0193: {present}/{}, matched in Artists.json: {matched}/{}",
            arts.artists.len(),
            exp_artists.len()
        );
    }
    println!("  Artist (Visible, playlist_only): {vis_po:?}");
    println!("  Artist (Favorite Artist Status, suggestion_flag): {fav_sugg:?}");
    println!("  Artist (date_suggestion_flag_modified - Favorite Artist Date): {fav_diffs:?}");
    println!("  Artist (Visible, unk_24, unk_26_28, unk_28, unk_103): {unk_vs_vis:?}");
}

fn inspect_u228_namespaces(raw: &RawLibraryFile) {
    println!("\n=== 4. itma[228..236] NAMESPACE BREAKDOWN ===");
    let mut kinds: BTreeMap<String, usize> = BTreeMap::new();
    let mut other_samples = Vec::new();
    if let Some(tracks) = track_list(raw) {
        for tr in &tracks.tracks {
            let v = tr.header.itunes_store_matched_id;
            let hi = v >> 32;
            let lo = v & 0xFFFF_FFFF;
            let kind = if v == 0 {
                "zero".to_string()
            } else if (v & 0xFFFF_FFFF_FFFF_FFF0) == 0x7FFF_FFFF_FFFF_FFF0 {
                format!("sentinel_0x{v:016x}")
            } else if hi == 0 {
                "lo32_canonical".to_string()
            } else if lo == 0 {
                "hi32_shifted".to_string()
            } else {
                if other_samples.len() < 10 {
                    other_samples.push(format!("0x{v:016x}"));
                }
                "other_64".to_string()
            };
            *kinds.entry(kind).or_default() += 1;
        }
    }
    println!("  u228 breakdown: {kinds:?}");
    if !other_samples.is_empty() {
        println!("  other_64 samples: {other_samples:?}");
    }
}

fn inspect_timeline(extra_dbs: &[PathBuf]) -> Result<()> {
    if extra_dbs.is_empty() {
        return Ok(());
    }
    println!("\n=== 5. MULTI-SNAPSHOT TIMELINE (plma.unk_136, Trailer, lpma[324..328]) ===");
    for p in extra_dbs {
        let r =
            RawLibraryFile::open(p).with_context(|| format!("failed to parse {}", p.display()))?;
        let unk136 = library_master(&r).map_or(0, |m| m.header.unk_136.0);
        let trailer_prefix = r
            .sections
            .iter()
            .find_map(|s| match &s.child {
                HsmaChild::Unknown {
                    kind: SectionKind::Trailer,
                    raw_bytes,
                    ..
                } => Some(hex::encode(raw_bytes.get(..12).unwrap_or(raw_bytes))),
                _ => None,
            })
            .unwrap_or_else(|| "none".to_string());
        let max_sync = track_list(&r).map_or(0, |ts| {
            ts.tracks
                .iter()
                .map(|tr| tr.header.date_cloud_synced.0)
                .max()
                .unwrap_or(0)
        });
        let mut sugg_matrix: BTreeMap<(u16, bool), usize> = BTreeMap::new();
        if let Some(pls) = playlist_list(&r) {
            for pl in &pls.playlists {
                let ts324 = pl
                    .header
                    .date_suggestion_flag_modified
                    .unwrap_or(AppleTimestamp(0));
                *sugg_matrix
                    .entry((pl.header.suggestion_flag, ts324.0 > 2))
                    .or_default() += 1;
            }
        }
        println!(
            "  {} | app={} | unk_136={} (0x{:04x}) | trailer={}.. | max_track_sync={} | lpma324_by_sugg={sugg_matrix:?}",
            p.display(),
            r.outer_header.version_string(),
            unk136,
            unk136,
            trailer_prefix,
            fmt_ts(AppleTimestamp(max_sync)),
        );
    }
    Ok(())
}

/// Correlates a `Library.musicdb` against Apple Data Export 2026 JSON files and optional extra snapshots.
pub(crate) fn run_export_2026(
    db_path: &Path,
    export_dir: &Path,
    extra_dbs: &[PathBuf],
) -> Result<()> {
    let raw = RawLibraryFile::open(db_path)
        .with_context(|| format!("failed to parse {}", db_path.display()))?;

    let exp_playlists: Vec<ExportPlaylist> = serde_json::from_str(&std::fs::read_to_string(
        export_dir.join("Apple Music Library Playlists.json"),
    )?)?;
    let exp_albums: Vec<ExportAlbum> = serde_json::from_str(&std::fs::read_to_string(
        export_dir.join("Apple Music Library Albums.json"),
    )?)?;
    let exp_artists: Vec<ExportArtist> = serde_json::from_str(&std::fs::read_to_string(
        export_dir.join("Apple Music Library Artists.json"),
    )?)?;

    inspect_playlists(&raw, &exp_playlists);
    inspect_albums(&raw, &exp_albums);
    inspect_artists(&raw, &exp_artists);
    inspect_u228_namespaces(&raw);
    inspect_timeline(extra_dbs)?;
    Ok(())
}
