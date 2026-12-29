//! Ad-hoc probe dissecting the Apple Music `23.1 -> 24.1` (and Apple TV `21.40 -> 24.1`) format migration.

use std::collections::{BTreeMap, HashMap};
use std::io::Cursor;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use binrw::BinWrite;

use musicdb::sections::{
    AlbumItem, BomaPayload, BomaSection, HsmaChild, LibraryMasterSection, PlaylistItem,
    RawLibraryFile, TrackItem,
};

fn serialize_le<T>(val: &T) -> Result<Vec<u8>>
where
    for<'a> T: BinWrite<Args<'a> = ()>,
{
    let mut buf = Cursor::new(Vec::new());
    val.write_le(&mut buf).context("failed to serialize struct")?;
    Ok(buf.into_inner())
}

fn find_plma(raw: &RawLibraryFile) -> Option<&LibraryMasterSection> {
    raw.sections.iter().find_map(|s| match &s.child {
        HsmaChild::LibraryMaster(p) => Some(p),
        _ => None,
    })
}

fn find_tracks(raw: &RawLibraryFile) -> &[TrackItem] {
    raw.sections
        .iter()
        .find_map(|s| match &s.child {
            HsmaChild::TrackList(l) => Some(l.tracks.as_slice()),
            _ => None,
        })
        .unwrap_or(&[])
}

fn find_albums(raw: &RawLibraryFile) -> &[AlbumItem] {
    raw.sections
        .iter()
        .find_map(|s| match &s.child {
            HsmaChild::AlbumList(l) => Some(l.albums.as_slice()),
            _ => None,
        })
        .unwrap_or(&[])
}

fn find_playlists(raw: &RawLibraryFile) -> &[PlaylistItem] {
    raw.sections
        .iter()
        .find_map(|s| match &s.child {
            HsmaChild::PlaylistList(l) => Some(l.playlists.as_slice()),
            _ => None,
        })
        .unwrap_or(&[])
}

fn playlist_name(p: &PlaylistItem) -> String {
    p.bomas
        .iter()
        .find(|b| b.subtype == 0x00C8)
        .and_then(BomaSection::decode_text)
        .unwrap_or_else(|| "<unnamed>".to_owned())
}

fn album_title(a: &AlbumItem) -> String {
    a.bomas
        .iter()
        .find(|b| b.subtype == 0x012C)
        .and_then(BomaSection::decode_text)
        .unwrap_or_else(|| "<unnamed>".to_owned())
}

fn decode_plist_value(b: &BomaSection) -> Option<plist::Value> {
    match &b.payload {
        BomaPayload::BinaryPlist { raw_bytes } | BomaPayload::RawStringUtf8 { raw_bytes } => {
            plist::Value::from_reader(std::io::Cursor::new(raw_bytes)).ok()
        }
        _ => None,
    }
}

fn diff_byte_offsets(a: &[u8], b: &[u8]) -> Vec<(usize, u8, u8)> {
    a.iter()
        .zip(b.iter())
        .enumerate()
        .filter_map(|(i, (&va, &vb))| (va != vb).then_some((i, va, vb)))
        .collect()
}

fn inspect_envelope_and_framing(a: &RawLibraryFile, b: &RawLibraryFile) -> Result<()> {
    println!("=== 1. Outer/Inner hfma, hsma headers, LPma padding ===");
    let oa = serialize_le(&a.outer_header)?;
    let ob = serialize_le(&b.outer_header)?;
    println!("  outer_hfma changed bytes: {:?}", diff_byte_offsets(&oa, &ob));

    let inner_a = a.sections.iter().find_map(|s| match &s.child {
        HsmaChild::InnerHfma(h) => Some(h),
        _ => None,
    });
    let inner_b = b.sections.iter().find_map(|s| match &s.child {
        HsmaChild::InnerHfma(h) => Some(h),
        _ => None,
    });
    if let (Some(ia), Some(ib)) = (inner_a, inner_b) {
        let sa = serialize_le(ia)?;
        let sb = serialize_le(ib)?;
        println!("  inner_hfma changed bytes: {:?}", diff_byte_offsets(&sa, &sb));
    }

    for (idx, (sa, sb)) in a.sections.iter().zip(b.sections.iter()).enumerate() {
        let ha = serialize_le(&sa.header)?;
        let hb = serialize_le(&sb.header)?;
        let diffs = diff_byte_offsets(&ha, &hb);
        if !diffs.is_empty() {
            println!(
                "  hsma[{idx}] kind={:?}: total_64={}->{}, changed bytes={diffs:?}",
                sa.header.kind(),
                sa.header.effective_total_size(),
                sb.header.effective_total_size(),
            );
        }
    }

    let pad_a = a.sections.iter().find_map(|s| match &s.child {
        HsmaChild::Padding(p) => Some(p),
        _ => None,
    });
    let pad_b = b.sections.iter().find_map(|s| match &s.child {
        HsmaChild::Padding(p) => Some(p),
        _ => None,
    });
    println!("  LPma padding identical: {}", pad_a == pad_b);
    if let (Some(pa), Some(pb)) = (pad_a, pad_b)
        && pa != pb
    {
        let sa = serialize_le(pa)?;
        let sb = serialize_le(pb)?;
        println!("  LPma diff bytes: {:?}", diff_byte_offsets(&sa, &sb));
    }
    Ok(())
}

fn inspect_cd_and_album_content(a: &RawLibraryFile, b: &RawLibraryFile) {
    println!("\n=== 2. Playlist 0x00CD semantic vs key-order diff & 1 iama boma content diff ===");
    let pls_a: HashMap<u64, &PlaylistItem> = find_playlists(a)
        .iter()
        .map(|p| (p.header.playlist_persistent_id, p))
        .collect();
    let mut cd_bytes_diff = 0usize;
    let mut cd_semantic_diff = 0usize;
    let mut cd_key_order_only = 0usize;
    for pb in find_playlists(b) {
        let Some(&pa) = pls_a.get(&pb.header.playlist_persistent_id) else {
            continue;
        };
        let cda = pa.bomas.iter().find(|x| x.subtype == 0x00CD);
        let cdb = pb.bomas.iter().find(|x| x.subtype == 0x00CD);
        if let (Some(xa), Some(xb)) = (cda, cdb)
            && xa != xb
        {
            cd_bytes_diff += 1;
            let va = decode_plist_value(xa);
            let vb = decode_plist_value(xb);
            if va.is_some() && va == vb {
                cd_key_order_only += 1;
            } else {
                cd_semantic_diff += 1;
                println!(
                    "  SEMANTIC 0x00CD diff on {:016X} {:?}:\n    A: {va:?}\n    B: {vb:?}",
                    pb.header.playlist_persistent_id,
                    playlist_name(pb),
                );
            }
        }
    }
    println!(
        "  0x00CD summary: bytes_diff={cd_bytes_diff}, key_order_only={cd_key_order_only}, semantic_diff={cd_semantic_diff}"
    );

    // Find the 1 iama boma content diff
    let albums_a: HashMap<u64, &AlbumItem> = find_albums(a)
        .iter()
        .map(|x| (x.header.album_persistent_id, x))
        .collect();
    for ab in find_albums(b) {
        let Some(&aa) = albums_a.get(&ab.header.album_persistent_id) else {
            continue;
        };
        if aa.bomas.len() != ab.bomas.len() {
            println!(
                "  iama {:016X} {:?} boma len {} -> {}",
                ab.header.album_persistent_id,
                album_title(ab),
                aa.bomas.len(),
                ab.bomas.len()
            );
            continue;
        }
        for (xa, xb) in aa.bomas.iter().zip(ab.bomas.iter()) {
            if xa == xb {
                continue;
            }
            let counter_only = match (&xa.payload, &xb.payload) {
                (BomaPayload::StringSection(sa), BomaPayload::StringSection(sb)) => {
                    sa.raw_string_bytes == sb.raw_string_bytes
                        && sa.encoding == sb.encoding
                        && sa.unk_12 == sb.unk_12
                }
                _ => false,
            };
            if !counter_only {
                let va = decode_plist_value(xa);
                let vb = decode_plist_value(xb);
                println!(
                    "  iama {:016X} {:?} boma {:#06X} content diff (plist_eq={}):\n    A_raw={:?}\n    B_raw={:?}",
                    ab.header.album_persistent_id,
                    album_title(ab),
                    xa.subtype,
                    va.is_some() && va == vb,
                    xa.payload,
                    xb.payload,
                );
            }
        }
    }
}

fn summarize_timeline_file(path: &Path) -> Result<()> {
    let raw =
        RawLibraryFile::open(path).with_context(|| format!("failed to open {}", path.display()))?;
    let tracks = find_tracks(&raw);
    let albums = find_albums(&raw);
    let playlists = find_playlists(&raw);
    let ext_subs: &[u32] = &[0x0010, 0x0012, 0x0013, 0x0016, 0x002E, 0x003F, 0x0040];

    let mut m53 = 0usize;
    let mut m55 = 0usize;
    let mut non_m1000 = 0usize;
    for t in tracks {
        let has_ext = t.bomas.iter().any(|b| ext_subs.contains(&b.subtype));
        if (t.header.has_extended_text_metadata != 0) != has_ext {
            m53 += 1;
        }
        let bounds = t.header.playback_start_ms != 0 || t.header.playback_stop_ms != 0;
        if (t.header.has_playback_or_bounds_activity != 0)
            != (t.header.has_been_played != 0 || bounds)
        {
            m55 += 1;
        }
        if t.header.title_sort_order % 1000 != 0 {
            non_m1000 += 1;
        }
    }
    let mut inh_dist: BTreeMap<(u8, u8), usize> = BTreeMap::new();
    for a in albums {
        if a.header.star_rating == 0 {
            *inh_dist
                .entry((a.header.star_rating, a.header.star_rating_inheritance))
                .or_default() += 1;
        }
    }
    let mut ce_pl = 0usize;
    let mut da_pl = 0usize;
    let mut master_kind = "none";
    for p in playlists {
        let ce = p.bomas.iter().filter(|x| x.subtype == 0x00CE).count();
        let da = p.bomas.iter().filter(|x| x.subtype == 0x00DA).count();
        if ce > 0 {
            ce_pl += 1;
        }
        if da > 0 {
            da_pl += 1;
        }
        if p.header.is_master_playlist != 0 {
            master_kind = match (ce > 0, da > 0) {
                (true, false) => "CE(ipfa)",
                (false, true) => "DA(IPfa)",
                (false, false) => "empty",
                (true, true) => "MIXED",
            };
        }
    }
    let plma_s = find_plma(&raw).map(|p| {
        (
            p.header.cloud_sync_schema_version.unwrap_or(0),
            p.header.local_schema_version.unwrap_or(0),
        )
    });
    let short_name = path
        .parent()
        .and_then(|p| p.parent())
        .and_then(|p| p.file_name())
        .and_then(|s| s.to_str())
        .unwrap_or("?");
    let bundle_name = path
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|s| s.to_str())
        .unwrap_or("?");
    println!(
        "  {short_name}/{bundle_name}: v={} ({}.{}) plma={plma_s:?} master={master_kind:8} ce_pl={ce_pl:3} da_pl={da_pl:3} | m53={m53:3} m55={m55:3} non1000={non_m1000:4} inh0={:?}",
        raw.outer_header.version_string(),
        raw.outer_header.major_version,
        raw.outer_header.minor_version,
        inh_dist.get(&(0, 0)).copied().unwrap_or(0),
    );
    Ok(())
}

fn tally_track_flags(ta: &TrackItem, tb: &TrackItem, target: &mut BTreeMap<&'static str, usize>) {
    let h = &tb.header;
    let flags = [
        ("remember_pos", h.checkbox_remember_playback_position != 0),
        ("skip_shuffle", h.checkbox_skip_when_shuffling != 0),
        ("disabled", h.checkbox_disabled != 0),
        ("gapless", h.checkbox_part_of_gapless_album != 0),
        ("show_composer", h.checkbox_show_composer_in_all_views != 0),
        ("work_movement", h.checkbox_use_work_and_movement != 0),
        ("vol_adj", h.volume_adjustment != 0),
        ("star_rating", h.star_rating != 0),
        ("playlist_only", h.playlist_only != 0),
        ("purchased_grp", h.purchased_album_group != 0),
        ("non_music_kind", h.media_kind != 1),
        ("unk_32", *h.unk_32 != 0),
        ("has_ext_b", h.has_extended_text_metadata != 0),
        ("has_ext_a", ta.header.has_extended_text_metadata != 0),
        ("has_0017", tb.bomas.iter().any(|x| x.subtype == 0x0017)),
        ("has_file_url", tb.bomas.iter().any(|x| x.subtype == 0x000B)),
    ];
    for (name, present) in flags {
        if present {
            *target.entry(name).or_default() += 1;
        }
    }
}

fn inspect_m55_and_tv_tracks(
    a: &RawLibraryFile,
    b: &RawLibraryFile,
    timeline: &[PathBuf],
) -> Result<()> {
    println!(
        "\n=== 2b. What do the 298 itma[55] (1->0) tracks & TV m55 tracks have in common? ==="
    );
    let tracks_a: HashMap<u64, &TrackItem> = find_tracks(a)
        .iter()
        .map(|t| (t.header.track_persistent_id, t))
        .collect();
    let mut flag_counts_changed: BTreeMap<&'static str, usize> = BTreeMap::new();
    let mut flag_counts_all_zero: BTreeMap<&'static str, usize> = BTreeMap::new();
    let mut changed_total = 0usize;
    let mut other_zero_total = 0usize;
    for tb in find_tracks(b) {
        let Some(&ta) = tracks_a.get(&tb.header.track_persistent_id) else {
            continue;
        };
        if ta.header.has_playback_or_bounds_activity == 1
            && tb.header.has_playback_or_bounds_activity == 0
        {
            changed_total += 1;
            tally_track_flags(ta, tb, &mut flag_counts_changed);
        } else if ta.header.has_playback_or_bounds_activity == 0 {
            other_zero_total += 1;
            tally_track_flags(ta, tb, &mut flag_counts_all_zero);
        }
    }
    println!("  changed_55 (n={changed_total}): {flag_counts_changed:?}");
    println!("  stayed_0   (n={other_zero_total}): {flag_counts_all_zero:?}");

    if let Some(tv_path) = timeline.iter().find(|p| p.to_string_lossy().contains("tv-downloads")) {
        let tv = RawLibraryFile::open(tv_path)?;
        for t in find_tracks(&tv) {
            let h = &t.header;
            let tps = t.bomas.iter().find_map(|x| match &x.payload {
                BomaPayload::TrackPlaysSkips(p) => Some(p),
                _ => None,
            });
            println!(
                "  TV track {:016X}: [30..56]=skip_shuf={} played={} unk32={} cloud_sync={} unk34={:02X?} comp={} pl_only={} dis={} gapless={} rem_pos={} show_comp={} work={} [53]={} [54]={} [55]={} media_kind={:#X} start={} stop={} vol={} tps={tps:?}",
                h.track_persistent_id,
                h.checkbox_skip_when_shuffling,
                h.has_been_played,
                *h.unk_32,
                h.is_cloud_synced,
                *h.unk_34_38,
                h.checkbox_album_is_compilation,
                h.playlist_only,
                h.checkbox_disabled,
                h.checkbox_part_of_gapless_album,
                h.checkbox_remember_playback_position,
                h.checkbox_show_composer_in_all_views,
                h.checkbox_use_work_and_movement,
                h.has_extended_text_metadata,
                h.has_asset_info_plist,
                h.has_playback_or_bounds_activity,
                h.media_kind,
                h.playback_start_ms,
                h.playback_stop_ms,
                h.volume_adjustment,
            );
        }
    }
    Ok(())
}

pub(crate) fn run_migration_24_1(
    old_path: &Path,
    new_path: &Path,
    timeline: &[PathBuf],
) -> Result<()> {
    let raw_a = RawLibraryFile::open(old_path)
        .with_context(|| format!("failed to open {}", old_path.display()))?;
    let raw_b = RawLibraryFile::open(new_path)
        .with_context(|| format!("failed to open {}", new_path.display()))?;

    inspect_envelope_and_framing(&raw_a, &raw_b)?;
    inspect_cd_and_album_content(&raw_a, &raw_b);
    inspect_m55_and_tv_tracks(&raw_a, &raw_b, timeline)?;
    if !timeline.is_empty() {
        println!(
            "\n=== 3. Corpus timeline (version, schema, ipfa/IPfa, itma[53]/[55], sort compaction) ==="
        );
        for p in timeline {
            summarize_timeline_file(p)?;
        }
    }
    Ok(())
}
