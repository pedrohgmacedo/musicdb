//! Ad-hoc probe inspecting the `2026-12-13-offline-trailer-and-enum-sweep` campaign.
//!
//! Runs a full analysis across all 12 campaign steps (`00_baseline` through
//! `10b_exp2i_undo_suggestion_flags`):
//! 1. Byte-for-byte lossless round-trip verification of every `Library.musicdb` and
//!    `Library Preferences.musicdb` capture.
//! 2. Part 1 (`00`..`10b`): `hsma subtype=10` 65-byte `Trailer`, `hfma.revision_hash`,
//!    `hfma.date_modified`, `plma` fields, and `Library Preferences.musicdb` diffs.
//! 3. Part 2 (`06_playback_settings_and_eq`): diffs vs `05` in `Library.musicdb` /
//!    `Library Preferences.musicdb` and Equalizer preset assignments (`boma 0x0007`).
//! 4. Part 2 (`07_smart_playlist_enum_sweep`): complete `SmartPlaylistOptions` + `SLst`
//!    rule dumps for all 7 sweep Smart Playlists.
//! 5. Part 2 (`08_playlist_views_and_template_cover`): `lpma` artwork/sort fields, `0x00CD`
//!    recipe plist, and every `preferences/*.plist` sidecar.
//! 6. Part 2 (`09_mono_audio_and_cnid_sfid`): full `ItmaHeader` + `TrackNumerics` + `boma`
//!    inspection for `ZZZ Sandbox Mono MP3` and `ZZZ Sandbox CNID SFID Probe`.
//! 7. Part 2 (`10a` / `10b` Exp `2I`): `suggestion_flag` and `date_suggestion_flag_modified`
//!    transitions across tracks (`itma`), albums (`iama`), and playlists (`lpma`).

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow};
use musicdb::sections::{
    AlbumItem, AppleTimestamp, BomaPayload, BomaSection, HsmaChild, LibraryMasterSection,
    PlaylistItem, RawLibraryFile, SectionKind, SlstSection, SmartRuleChild, TrackItem,
    TrackNumerics,
};
use musicdb::{Library, SmartField, SmartLimitUnit, SmartOperatorFlags};

const STEPS: &[&str] = &[
    "00_baseline",
    "01_noop_reopen",
    "02_track_metadata_edit",
    "03_second_metadata_edit",
    "04_settings_toggle",
    "05_revert_sandbox_edits",
    "06_playback_settings_and_eq",
    "07_smart_playlist_enum_sweep",
    "08_playlist_views_and_template_cover",
    "09_mono_audio_and_cnid_sfid",
    "10a_exp2i_set_suggestion_flags",
    "10b_exp2i_undo_suggestion_flags",
];

fn fmt_ts(ts: AppleTimestamp) -> String {
    match ts.to_utc() {
        Some(t) => t.to_string(),
        None => format!("raw({})", ts.0),
    }
}

fn fmt_fourcc(v: u32) -> String {
    let b = v.to_be_bytes();
    if b.iter().all(|c| c.is_ascii_graphic() || *c == b' ') {
        String::from_utf8_lossy(&b).into_owned()
    } else {
        format!("0x{v:08X}")
    }
}

fn step_db<'a>(map: &'a BTreeMap<&str, RawLibraryFile>, step: &str) -> Result<&'a RawLibraryFile> {
    map.get(step)
        .ok_or_else(|| anyhow!("missing step snapshot {step}"))
}

fn load_and_verify_roundtrip(path: &Path) -> Result<RawLibraryFile> {
    let raw_bytes = musicdb::crypto::load_raw_musicdb(path)
        .with_context(|| format!("decrypt {}", path.display()))?;
    let parsed = RawLibraryFile::from_raw_bytes(&raw_bytes)
        .with_context(|| format!("parse {}", path.display()))?;
    let reserialized = parsed
        .to_raw_bytes()
        .with_context(|| format!("serialize {}", path.display()))?;
    anyhow::ensure!(
        raw_bytes == reserialized,
        "round-trip mismatch for {}: {} bytes vs {} bytes",
        path.display(),
        raw_bytes.len(),
        reserialized.len()
    );
    Ok(parsed)
}

fn find_trailer(raw: &RawLibraryFile) -> Option<&[u8]> {
    raw.sections.iter().find_map(|s| match &s.child {
        HsmaChild::Unknown {
            kind: SectionKind::Trailer,
            raw_bytes,
            ..
        } => Some(raw_bytes.as_slice()),
        _ => None,
    })
}

fn find_plma(raw: &RawLibraryFile) -> Option<&LibraryMasterSection> {
    raw.sections.iter().find_map(|s| match &s.child {
        HsmaChild::LibraryMaster(m) => Some(m),
        _ => None,
    })
}

fn find_tracks(raw: &RawLibraryFile) -> &[TrackItem] {
    raw.sections
        .iter()
        .find_map(|s| match &s.child {
            HsmaChild::TrackList(t) => Some(t.tracks.as_slice()),
            _ => None,
        })
        .unwrap_or(&[])
}

fn find_albums(raw: &RawLibraryFile) -> &[AlbumItem] {
    raw.sections
        .iter()
        .find_map(|s| match &s.child {
            HsmaChild::AlbumList(a) => Some(a.albums.as_slice()),
            _ => None,
        })
        .unwrap_or(&[])
}

fn find_playlists(raw: &RawLibraryFile) -> &[PlaylistItem] {
    raw.sections
        .iter()
        .find_map(|s| match &s.child {
            HsmaChild::PlaylistList(p) => Some(p.playlists.as_slice()),
            _ => None,
        })
        .unwrap_or(&[])
}

fn boma_text(bomas: &[BomaSection], subtype: u32) -> Option<String> {
    bomas
        .iter()
        .find(|b| b.subtype == subtype)
        .and_then(BomaSection::decode_text)
}

fn track_title(t: &TrackItem) -> String {
    boma_text(&t.bomas, 0x0002)
        .unwrap_or_else(|| format!("<pid:{:016X}>", t.header.track_persistent_id))
}

fn album_title(a: &AlbumItem) -> String {
    boma_text(&a.bomas, 0x012C)
        .unwrap_or_else(|| format!("<pid:{:016X}>", a.header.album_persistent_id))
}

fn playlist_name(p: &PlaylistItem) -> String {
    boma_text(&p.bomas, 0x00C8)
        .unwrap_or_else(|| format!("<pid:{:016X}>", p.header.playlist_persistent_id))
}

fn print_slst(slst: &SlstSection, indent: usize) {
    let pad = " ".repeat(indent);
    println!(
        "{pad}SLst: unk_4=0x{:08X} rule_count={} conjunction={} ({})",
        *slst.unk_4,
        slst.rule_count,
        slst.conjunction,
        if slst.conjunction == 0 { "ALL" } else { "ANY" }
    );
    for (idx, rule) in slst.rules.iter().enumerate() {
        let field = SmartField::from(rule.field_id);
        let op = SmartOperatorFlags::from_bits_retain(rule.comparison_method);
        println!(
            "{pad}  [{idx}] field=0x{:02X} ({field:?}) cmp=0x{:08X} ({op:?}) nested=0x{:08X} unk44={} unk48={} child_size={}",
            rule.field_id,
            rule.comparison_method,
            rule.is_nested_rule_group,
            *rule.unk_44,
            *rule.unk_48,
            rule.child_size,
        );
        if slst.unk_16_136.iter().any(|&b| b != 0) {
            println!("{pad}      SLst unk_16_136 non-zero!");
        }
        if rule.unk_12_44.iter().any(|&b| b != 0) {
            println!("{pad}      rule.unk_12_44={}", hex::encode(*rule.unk_12_44));
        }
        match &rule.child {
            SmartRuleChild::Nested(sub) => print_slst(sub, indent + 4),
            SmartRuleChild::StringUtf16Be { .. } => {
                println!(
                    "{pad}      StringUtf16Be: {:?}",
                    rule.child.decode_text().unwrap_or_default()
                );
            }
            SmartRuleChild::Arguments(a) => {
                println!(
                    "{pad}      Args: arg0={} (0x{:X}) arg1={} arg2={} arg3={} (0x{:X}) arg4={} arg5={} unk48={} unk56={} unk64={}",
                    a.arg_0,
                    a.arg_0,
                    a.arg_1,
                    a.arg_2,
                    a.arg_3,
                    a.arg_3,
                    a.arg_4,
                    a.arg_5,
                    *a.unk_48_56,
                    *a.unk_56_64,
                    *a.unk_64
                );
            }
            SmartRuleChild::Raw(bytes) => {
                println!(
                    "{pad}      Raw({} bytes): {}",
                    bytes.len(),
                    hex::encode(bytes.as_slice())
                );
            }
            _ => {}
        }
    }
}

fn dump_numerics(n: &TrackNumerics) {
    println!(
        "    TrackNumerics(kind={} tdID=0x{:016X}): sample_rate={} fourcc={} codec={} container={} channels={} bitrate={} size={} dur_ms={} vbr={} mp3={} vid={} emb_art={} art_cnt={}",
        n.subrecord_kind,
        n.track_data_id,
        n.sample_rate,
        fmt_fourcc(n.file_type_fourcc),
        fmt_fourcc(n.codec_fourcc),
        n.container_format_kind,
        n.audio_channel_count,
        n.bit_rate,
        n.file_size,
        n.duration_ms,
        n.is_vbr,
        n.is_local_mp3,
        n.is_local_video,
        n.has_embedded_artwork,
        n.artwork_count,
    );
    println!(
        "      store: adam1={} adam2={} adam3={} adam4={} storefront={} album_id={} artist_id={} alb_art_id={} genre_id={} acct={} purchaser={} drm_acct={} drm_plat={} drm_ver=0x{:08X}",
        n.store_track_adam_id,
        n.store_track_adam_id_2,
        n.store_track_adam_id_3,
        n.store_track_adam_id_4,
        n.storefront_id,
        n.apple_music_store_album_id,
        n.apple_music_store_artist_id,
        n.apple_music_store_album_artist_id,
        n.store_genre_id,
        n.apple_store_account_id,
        n.purchaser_account_id,
        n.drm_account_id,
        n.drm_platform,
        n.drm_version_restrictions,
    );
    println!(
        "      dates: added={} mod={} purch={} rel={} sync={} unk116={}",
        fmt_ts(n.date_added),
        fmt_ts(n.date_modified),
        fmt_ts(n.date_purchased),
        fmt_ts(n.date_released),
        fmt_ts(n.date_cloud_synced),
        *n.unk_116_cloud_timestamp,
    );
    println!(
        "      flags: unavail={} matched={:?} am_cat={} adm={} avail_cat={} asset_cont={} cat_lyr={} cloud_codec={}",
        n.is_cloud_unavailable,
        n.is_itunes_matched,
        n.is_apple_music_catalog,
        n.is_apple_digital_master,
        n.is_available_in_catalog,
        n.asset_container_kind,
        n.catalog_lyrics_state,
        n.cloud_codec_kind,
    );
    println!(
        "      unks: unk16={} unk21_24={:?} unk24_27={:?} unk28={} unk35={} unk37_39={:?} unk42_54={:?} unk55_59={:?} unk68=0x{:X} unk96={} unk152=0x{:X} unk268={} unk300={} unk316={} unk360={}",
        *n.unk_16,
        *n.unk_21_24,
        *n.unk_24_27,
        *n.unk_28_32,
        *n.unk_35,
        *n.unk_37_39,
        *n.unk_42_54,
        *n.unk_55_59,
        *n.unk_68_file_type,
        *n.unk_96_100,
        *n.unk_152,
        *n.unk_268_272,
        *n.unk_300,
        *n.unk_316_320,
        *n.unk_360,
    );
    if n.unk_176_200.iter().any(|&b| b != 0) {
        println!("      unk_176_200={}", hex::encode(*n.unk_176_200));
    }
    if n.unk_216_248.iter().any(|&b| b != 0) {
        println!("      unk_216_248={}", hex::encode(*n.unk_216_248));
    }
}

fn dump_plma_diff(label: &str, a: &RawLibraryFile, b: &RawLibraryFile) {
    let (Some(ma), Some(mb)) = (find_plma(a), find_plma(b)) else {
        return;
    };
    if ma.header == mb.header && ma.bomas == mb.bomas {
        println!("  [{label}] plma IDENTICAL (header + bomas)");
        return;
    }
    println!("  [{label}] plma CHANGED:");
    if ma.header != mb.header {
        println!("    header A: {:?}", ma.header);
        println!("    header B: {:?}", mb.header);
    }
    if ma.bomas != mb.bomas {
        println!("    bomas count: {} -> {}", ma.bomas.len(), mb.bomas.len());
        for (i, bm) in mb.bomas.iter().enumerate() {
            if ma.bomas.get(i) != Some(bm) {
                println!(
                    "    boma[{i}] subtype=0x{:04X} ({}) text={:?}",
                    bm.subtype,
                    bm.kind(),
                    bm.decode_text()
                );
            }
        }
    }
}

type StepMap = BTreeMap<&'static str, RawLibraryFile>;

fn load_and_print_trailers(campaign_dir: &Path) -> Result<(StepMap, StepMap)> {
    let mut lib_dbs = BTreeMap::new();
    let mut pref_dbs = BTreeMap::new();
    let mut prev_trailer: Option<Vec<u8>> = None;

    println!("=== 1. ROUND-TRIP VERIFICATION & TRAILER TIMELINE (ALL 12 STEPS) ===");
    for &step in STEPS {
        let bundle = campaign_dir
            .join(step)
            .join("Apple Music Library.musiclibrary");
        let lib_raw = load_and_verify_roundtrip(&bundle.join("Library.musicdb"))?;
        let pref_raw = load_and_verify_roundtrip(&bundle.join("Library Preferences.musicdb"))?;

        let lib_tr = find_trailer(&lib_raw).unwrap_or(&[]);
        let pref_tr = find_trailer(&pref_raw).unwrap_or(&[]);
        let same_as_pref = lib_tr == pref_tr;
        let changed = prev_trailer.as_deref() != Some(lib_tr);
        let plma = find_plma(&lib_raw);
        let keep_org = plma.map(|m| m.header.checkbox_keep_media_folder_organized);
        let unk136 = plma.map(|m| *m.header.unk_136);
        let unk128 = plma.map(|m| *m.header.unk_128);

        println!(
            "{step:38} | mod={} | rev=0x{:016X} (pref=0x{:016X}) | keep={keep_org:?} unk136={unk136:?} unk128={unk128:?} | tr_len={} eq_pref={same_as_pref} ROTATED={changed}",
            fmt_ts(lib_raw.outer_header.date_modified),
            lib_raw.outer_header.revision_hash,
            pref_raw.outer_header.revision_hash,
            lib_tr.len(),
        );
        if changed {
            println!("    TRAILER ({}B): {}", lib_tr.len(), hex::encode(lib_tr));
        }
        prev_trailer = Some(lib_tr.to_vec());
        lib_dbs.insert(step, lib_raw);
        pref_dbs.insert(step, pref_raw);
    }
    Ok((lib_dbs, pref_dbs))
}

fn print_pref_and_playback_diffs(
    lib_dbs: &BTreeMap<&str, RawLibraryFile>,
    pref_dbs: &BTreeMap<&str, RawLibraryFile>,
) -> Result<()> {
    println!("\n=== 2. LIBRARY PREFERENCES.MUSICDB SECTIONS & DIFFS ===");
    let base_pref = step_db(pref_dbs, "00_baseline")?;
    let kinds: Vec<String> = base_pref
        .sections
        .iter()
        .map(|s| {
            let len = match &s.child {
                HsmaChild::Unknown { raw_bytes, .. } => raw_bytes.len(),
                _ => 0,
            };
            format!("{:?}({len})", s.header.kind())
        })
        .collect();
    println!("  00_baseline Library Preferences hsma sections: {kinds:?}");
    for s in &base_pref.sections {
        if let HsmaChild::Unknown {
            kind,
            signature,
            raw_bytes,
        } = &s.child
        {
            println!(
                "    kind={kind:?} sig={} len={} hex={}",
                hex::encode(signature),
                raw_bytes.len(),
                hex::encode(raw_bytes)
            );
        }
    }
    for pair in STEPS.windows(2) {
        let [step_a, step_b] = pair else { continue };
        let a = step_db(pref_dbs, step_a)?;
        let b = step_db(pref_dbs, step_b)?;
        let diffs: Vec<String> = a
            .sections
            .iter()
            .zip(&b.sections)
            .enumerate()
            .filter(|(_, (sa, sb))| sa != sb)
            .map(|(i, (_, sb))| format!("#{i}:{:?}", sb.header.kind()))
            .collect();
        println!(
            "  Pref diff {step_a} -> {step_b}: hfma_eq={} changed_hsma={diffs:?}",
            a.outer_header == b.outer_header
        );
    }

    println!("\n=== 3. STEP 03->04->05->06 PLMA & EQ PRESET DIFFS ===");
    dump_plma_diff(
        "03 -> 04 (keep_organized)",
        step_db(lib_dbs, "03_second_metadata_edit")?,
        step_db(lib_dbs, "04_settings_toggle")?,
    );
    dump_plma_diff(
        "04 -> 05 (revert)",
        step_db(lib_dbs, "04_settings_toggle")?,
        step_db(lib_dbs, "05_revert_sandbox_edits")?,
    );
    dump_plma_diff(
        "05 -> 06 (playback settings & EQ)",
        step_db(lib_dbs, "05_revert_sandbox_edits")?,
        step_db(lib_dbs, "06_playback_settings_and_eq")?,
    );
    println!("  EQ presets (`boma 0x0007`) in 06_playback_settings_and_eq:");
    for t in find_tracks(step_db(lib_dbs, "06_playback_settings_and_eq")?) {
        if let Some(eq) = boma_text(&t.bomas, 0x0007) {
            println!("    {:32} -> {eq:?}", track_title(t));
        }
    }
    Ok(())
}

fn print_smart_playlist_sweep(lib_dbs: &BTreeMap<&str, RawLibraryFile>) -> Result<()> {
    println!("\n=== 4. STEP 07: SMART PLAYLIST ENUM SWEEP ===");
    for p in find_playlists(step_db(lib_dbs, "07_smart_playlist_enum_sweep")?) {
        let name = playlist_name(p);
        if !name.starts_with("ZZZ SP ") {
            continue;
        }
        println!(
            "\n--- Smart Playlist: {name:?} (pid=0x{:016X}) ---",
            p.header.playlist_persistent_id
        );
        for b in &p.bomas {
            match &b.payload {
                BomaPayload::SmartPlaylistOptions(o) => {
                    let unit = SmartLimitUnit::from(o.limit_unit);
                    println!(
                        "  Options: live={} enable_rules={} enable_limit={} limit_unit={} ({unit:?}) limit_sel=0x{:02X} ({}) limit_cnt={} checked_only={} negate={} genius={} unk5_8={:?} unk15={} unk16=0x{:02X} ({})",
                        o.checkbox_live_updating,
                        o.checkbox_enable_matching_rules,
                        o.checkbox_enable_limit,
                        o.limit_unit,
                        o.limit_selection_method,
                        o.limit_selection_method,
                        o.limit_count,
                        o.checkbox_match_only_checked_items,
                        o.negate_limit_selection_method,
                        o.is_genius,
                        *o.unk_5_8,
                        *o.unk_15,
                        *o.unk_16,
                        *o.unk_16,
                    );
                    let nz: Vec<(usize, u8)> = o
                        .unk_17_112
                        .iter()
                        .enumerate()
                        .filter(|&(_, &v)| v != 0)
                        .map(|(i, &v)| (17 + i, v))
                        .collect();
                    if !nz.is_empty() {
                        println!("  Options unk_17_112 non-zero: {nz:?}");
                    }
                }
                BomaPayload::SmartPlaylistRules(slst) => print_slst(slst, 2),
                _ => {}
            }
        }
    }
    Ok(())
}

fn print_playlist_views_and_template(
    campaign_dir: &Path,
    lib_dbs: &BTreeMap<&str, RawLibraryFile>,
) -> Result<()> {
    println!("\n=== 5. STEP 08: PLAYLIST VIEWS & TEMPLATE COVER ===");
    let step08_dir = campaign_dir
        .join("08_playlist_views_and_template_cover")
        .join("Apple Music Library.musiclibrary");
    let mut pid_to_name: HashMap<u64, String> = HashMap::new();
    for p in find_playlists(step_db(lib_dbs, "08_playlist_views_and_template_cover")?) {
        let name = playlist_name(p);
        pid_to_name.insert(p.header.playlist_persistent_id, name.clone());
        if !name.starts_with("ZZZ Sort ") && name != "ZZZ Template Cover" {
            continue;
        }
        println!(
            "  Playlist {name:?}: pid=0x{:016X} unk192={} art_src={} art_state={} art_sk={} art_fmt={} uuid={}",
            p.header.playlist_persistent_id,
            *p.header.unk_192,
            p.header.artwork_source_kind,
            p.header.artwork_cache_state,
            p.header.artwork_size_kind,
            p.header.artwork_image_format,
            hex::encode(p.header.artwork_uuid),
        );
        for b in &p.bomas {
            if matches!(
                b.payload,
                BomaPayload::PlaylistItem(_) | BomaPayload::PlaylistItemCompact(_)
            ) {
                continue;
            }
            println!(
                "    boma 0x{:04X} ({}): {:?}",
                b.subtype,
                b.kind(),
                b.decode_text()
            );
            if b.subtype == 0x00CD
                && let BomaPayload::RawStringUtf8 { raw_bytes }
                | BomaPayload::BinaryPlist { raw_bytes }
                | BomaPayload::Unknown { raw_bytes } = &b.payload
                && let Ok(val) = plist::from_bytes::<plist::Value>(raw_bytes)
            {
                println!("      0x00CD parsed plist: {val:#?}");
            }
        }
    }
    println!("\n  Sidecar plists in 08_playlist_views_and_template_cover/preferences/:");
    let mut plist_paths: Vec<PathBuf> = std::fs::read_dir(step08_dir.join("preferences"))?
        .collect::<std::io::Result<Vec<_>>>()?
        .into_iter()
        .map(|e| e.path())
        .collect();
    plist_paths.sort();
    for path in plist_paths {
        let fname = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        let label = fname
            .strip_prefix("Playlist_")
            .and_then(|s| s.strip_suffix(".plist"))
            .and_then(|hex_id| u64::from_str_radix(hex_id, 16).ok())
            .and_then(|pid| pid_to_name.get(&pid).cloned())
            .unwrap_or_else(|| fname.to_string());
        let val = plist::Value::from_file(&path)
            .with_context(|| format!("read plist {}", path.display()))?;
        println!("  --- {fname} ({label}) ---\n{val:#?}");
    }
    Ok(())
}

fn print_mono_and_cnid_probe(
    campaign_dir: &Path,
    lib_dbs: &BTreeMap<&str, RawLibraryFile>,
) -> Result<()> {
    println!("\n=== 6. STEP 09: MONO MP3 & CNID/SFID PROBE ===");
    let step09_lib_path = campaign_dir
        .join("09_mono_audio_and_cnid_sfid")
        .join("Apple Music Library.musiclibrary")
        .join("Library.musicdb");
    let domain_lib = Library::open(&step09_lib_path)?;
    for t in find_tracks(step_db(lib_dbs, "09_mono_audio_and_cnid_sfid")?) {
        let title = track_title(t);
        if !title.contains("Mono") && !title.contains("CNID") {
            continue;
        }
        let h = &t.header;
        println!(
            "\n--- Track: {title:?} (pid=0x{:016X}) ---",
            h.track_persistent_id
        );
        println!(
            "  itma: cloud_status={} cloud_sync_state={} is_cloud_synced={} dl_status={} store_media_kind={} media_kind=0x{:X} purch_grp={} store_artist_id={} matched_id=0x{:016X} saga1=0x{:016X} saga=0x{:016X} acct={} art_src={} art_state={} audio_traits=0x{:02X}",
            h.cloud_status,
            h.cloud_sync_state,
            h.is_cloud_synced,
            h.downloaded_status,
            h.store_media_kind,
            h.media_kind,
            h.purchased_album_group,
            h.apple_music_store_artist_id,
            h.itunes_store_matched_id,
            h.cloud_saga_id_1,
            h.cloud_saga_id,
            h.apple_store_account_id,
            h.artwork_source_kind,
            h.artwork_cache_state,
            h.audio_traits,
        );
        for b in &t.bomas {
            match &b.payload {
                BomaPayload::TrackNumerics(n) => dump_numerics(n),
                _ => println!(
                    "    boma 0x{:04X} ({}): {:?}",
                    b.subtype,
                    b.kind(),
                    b.decode_text()
                ),
            }
        }
        if let Some(dt) = domain_lib
            .tracks
            .iter()
            .find(|dt| dt.persistent_id.0 == h.track_persistent_id)
        {
            println!(
                "  Domain Track: purchased={} store_track_adam_id={:?} storefront_id={:?} audio_channel_count={:?} cloud_status={:?}",
                dt.purchased,
                dt.store_track_adam_id,
                dt.storefront_id,
                dt.audio_channel_count,
                dt.cloud_status,
            );
        }
    }
    Ok(())
}

fn print_suggestion_flag_cycle(lib_dbs: &BTreeMap<&str, RawLibraryFile>) -> Result<()> {
    println!("\n=== 7. STEPS 09 -> 10a -> 10b: EXP 2I SUGGESTION FLAGS ===");
    let base_raw = step_db(lib_dbs, "09_mono_audio_and_cnid_sfid")?;
    let set_raw = step_db(lib_dbs, "10a_exp2i_set_suggestion_flags")?;
    let undo_raw = step_db(lib_dbs, "10b_exp2i_undo_suggestion_flags")?;

    println!("  Tracks (`itma`):");
    let t_base: HashMap<u64, &TrackItem> = find_tracks(base_raw)
        .iter()
        .map(|t| (t.header.track_persistent_id, t))
        .collect();
    let t_set: HashMap<u64, &TrackItem> = find_tracks(set_raw)
        .iter()
        .map(|t| (t.header.track_persistent_id, t))
        .collect();
    for tb in find_tracks(undo_raw) {
        let pid = tb.header.track_persistent_id;
        let (Some(t0), Some(t1)) = (t_base.get(&pid), t_set.get(&pid)) else {
            continue;
        };
        if t0.header != t1.header || t1.header != tb.header {
            println!(
                "    {:32} | 09: flag=0x{:04X} ts={} | 10a: flag=0x{:04X} ts={} | 10b: flag=0x{:04X} ts={}",
                track_title(tb),
                t0.header.suggestion_flag,
                fmt_ts(t0.header.date_suggestion_flag_modified),
                t1.header.suggestion_flag,
                fmt_ts(t1.header.date_suggestion_flag_modified),
                tb.header.suggestion_flag,
                fmt_ts(tb.header.date_suggestion_flag_modified),
            );
        }
    }

    println!("  Albums (`iama`):");
    let a_base: HashMap<u64, &AlbumItem> = find_albums(base_raw)
        .iter()
        .map(|a| (a.header.album_persistent_id, a))
        .collect();
    let a_set: HashMap<u64, &AlbumItem> = find_albums(set_raw)
        .iter()
        .map(|a| (a.header.album_persistent_id, a))
        .collect();
    for ab in find_albums(undo_raw) {
        let pid = ab.header.album_persistent_id;
        let (Some(a0), Some(a1)) = (a_base.get(&pid), a_set.get(&pid)) else {
            continue;
        };
        if a0.header != a1.header || a1.header != ab.header {
            println!(
                "    {:32} | 09: flag=0x{:04X} ts={} | 10a: flag=0x{:04X} ts={} | 10b: flag=0x{:04X} ts={}",
                album_title(ab),
                a0.header.suggestion_flag,
                fmt_ts(a0.header.date_suggestion_flag_modified),
                a1.header.suggestion_flag,
                fmt_ts(a1.header.date_suggestion_flag_modified),
                ab.header.suggestion_flag,
                fmt_ts(ab.header.date_suggestion_flag_modified),
            );
        }
    }

    print_playlist_suggestion_cycle(base_raw, set_raw, undo_raw);
    Ok(())
}

fn print_playlist_suggestion_cycle(
    base_raw: &RawLibraryFile,
    set_raw: &RawLibraryFile,
    undo_raw: &RawLibraryFile,
) {
    println!("  Playlists (`lpma`):");
    let p_base: HashMap<u64, &PlaylistItem> = find_playlists(base_raw)
        .iter()
        .map(|p| (p.header.playlist_persistent_id, p))
        .collect();
    let p_set: HashMap<u64, &PlaylistItem> = find_playlists(set_raw)
        .iter()
        .map(|p| (p.header.playlist_persistent_id, p))
        .collect();
    for pb in find_playlists(undo_raw) {
        let pid = pb.header.playlist_persistent_id;
        let (Some(p0), Some(p1)) = (p_base.get(&pid), p_set.get(&pid)) else {
            continue;
        };
        if p0.header != p1.header || p1.header != pb.header {
            println!(
                "    {:32} | 09: flag=0x{:04X} ts={:?} mod={} | 10a: flag=0x{:04X} ts={:?} mod={} | 10b: flag=0x{:04X} ts={:?} mod={}",
                playlist_name(pb),
                p0.header.suggestion_flag,
                p0.header.date_suggestion_flag_modified.map(fmt_ts),
                fmt_ts(p0.header.date_modified),
                p1.header.suggestion_flag,
                p1.header.date_suggestion_flag_modified.map(fmt_ts),
                fmt_ts(p1.header.date_modified),
                pb.header.suggestion_flag,
                pb.header.date_suggestion_flag_modified.map(fmt_ts),
                fmt_ts(pb.header.date_modified),
            );
        }
    }
}

pub(crate) fn run_offline_sweep(campaign_dir: &Path) -> Result<()> {
    let (lib_dbs, pref_dbs) = load_and_print_trailers(campaign_dir)?;
    print_pref_and_playback_diffs(&lib_dbs, &pref_dbs)?;
    print_smart_playlist_sweep(&lib_dbs)?;
    print_playlist_views_and_template(campaign_dir, &lib_dbs)?;
    print_mono_and_cnid_probe(campaign_dir, &lib_dbs)?;
    print_suggestion_flag_cycle(&lib_dbs)?;
    Ok(())
}
