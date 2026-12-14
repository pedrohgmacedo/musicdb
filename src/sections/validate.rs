//! Opt-in framing validation for [`RawLibraryFile`].

use std::fmt;

use super::album::{AlbumItem, AlbumItemHeader, AlbumListSection};
use super::artist::{ArtistItem, ArtistItemHeader, ArtistListSection};
use super::boma::{BomaPayload, BomaSection};
use super::cloud_deletion::CloudDeletionListSection;
use super::header::HfmaHeader;
use super::library_master::{LibraryMasterHeader, LibraryMasterSection};
use super::playlist::{
    PlaylistItem, PlaylistItemHeader, PlaylistListSection, SlstSection, SmartPlaylistRule,
    SmartRuleChild,
};
use super::social::{SocialProfileItem, SocialProfileListSection};
use super::track::{TrackItem, TrackListSection};
use super::{HsmaChild, HsmaSection, RawLibraryFile};

/// A binary framing size or child-count mismatch reported by [`RawLibraryFile::validate_framing`].
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct FramingIssue {
    /// Structural path to the section or record (for example `"sections[4].tracks[12].bomas[2]"`).
    pub path: String,
    /// Header field whose declared value disagrees with the serialized bytes or child count.
    pub field: &'static str,
    /// Value currently stored in the header field.
    pub declared: u64,
    /// Actual serialized byte size or child count implied by the AST.
    pub actual: u64,
}

impl fmt::Display for FramingIssue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}.{}: declared {}, actual {}",
            self.path, self.field, self.declared, self.actual
        )
    }
}

fn usize_to_u64(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}

fn check_eq(
    issues: &mut Vec<FramingIssue>,
    path: impl FnOnce() -> String,
    field: &'static str,
    declared: u64,
    actual: u64,
) {
    if declared != actual {
        issues.push(FramingIssue {
            path: path(),
            field,
            declared,
            actual,
        });
    }
}

fn opt_bytes<T>(opt: Option<&T>, size: u64) -> u64 {
    if opt.is_some() { size } else { 0 }
}

fn validate_hfma(header: &HfmaHeader, path: &str, issues: &mut Vec<FramingIssue>) -> u64 {
    let actual = 160u64.saturating_add(usize_to_u64(header.extra_bytes.len()));
    check_eq(
        issues,
        || path.to_owned(),
        "header_size",
        u64::from(header.header_size),
        actual,
    );
    actual
}

fn validate_plma_header(
    header: &LibraryMasterHeader,
    path: &str,
    issues: &mut Vec<FramingIssue>,
) -> u64 {
    let actual = 160u64
        .saturating_add(opt_bytes(header.unk_160_174.as_ref(), 14))
        .saturating_add(opt_bytes(header.cloud_sync_schema_version.as_ref(), 4))
        .saturating_add(opt_bytes(header.local_schema_version.as_ref(), 4))
        .saturating_add(opt_bytes(
            header.date_cloud_library_lease_expires.as_ref(),
            4,
        ))
        .saturating_add(usize_to_u64(header.unk_tail.len()));
    check_eq(
        issues,
        || path.to_owned(),
        "header_size",
        u64::from(header.header_size),
        actual,
    );
    actual
}

fn validate_album_header(
    header: &AlbumItemHeader,
    path: &str,
    issues: &mut Vec<FramingIssue>,
) -> u64 {
    let actual = 104u64
        .saturating_add(opt_bytes(header.apple_music_store_album_id.as_ref(), 8))
        .saturating_add(opt_bytes(header.apple_music_store_album_id_2.as_ref(), 8))
        .saturating_add(opt_bytes(header.date_cloud_synced.as_ref(), 4))
        .saturating_add(opt_bytes(header.date_released.as_ref(), 4))
        .saturating_add(opt_bytes(header.unk_128_136.as_ref(), 8))
        .saturating_add(opt_bytes(header.catalog_album_type.as_ref(), 4))
        .saturating_add(usize_to_u64(header.unk_tail.len()));
    check_eq(
        issues,
        || path.to_owned(),
        "header_size",
        u64::from(header.header_size),
        actual,
    );
    actual
}

fn validate_artist_header(
    header: &ArtistItemHeader,
    path: &str,
    issues: &mut Vec<FramingIssue>,
) -> u64 {
    let actual = 120u64
        .saturating_add(opt_bytes(header.date_cloud_synced.as_ref(), 4))
        .saturating_add(usize_to_u64(header.unk_tail.len()));
    check_eq(
        issues,
        || path.to_owned(),
        "header_size",
        u64::from(header.header_size),
        actual,
    );
    actual
}

fn validate_playlist_header(
    header: &PlaylistItemHeader,
    path: &str,
    issues: &mut Vec<FramingIssue>,
) -> u64 {
    let actual = 324u64
        .saturating_add(opt_bytes(header.date_suggestion_flag_modified.as_ref(), 4))
        .saturating_add(opt_bytes(header.unk_328_340.as_ref(), 12))
        .saturating_add(opt_bytes(
            header.author_social_profile_persistent_id.as_ref(),
            8,
        ))
        .saturating_add(opt_bytes(header.unk_348_356.as_ref(), 8))
        .saturating_add(opt_bytes(header.date_added.as_ref(), 4))
        .saturating_add(opt_bytes(header.unk_360_368.as_ref(), 8))
        .saturating_add(usize_to_u64(header.unk_tail.len()));
    check_eq(
        issues,
        || path.to_owned(),
        "header_size",
        u64::from(header.header_size),
        actual,
    );
    actual
}

fn validate_slst(slst: &SlstSection, path: &str, issues: &mut Vec<FramingIssue>) -> u64 {
    check_eq(
        issues,
        || path.to_owned(),
        "rule_count",
        u64::from(slst.rule_count),
        usize_to_u64(slst.rules.len()),
    );
    let mut total = 136u64;
    for (idx, rule) in slst.rules.iter().enumerate() {
        total = total.saturating_add(validate_smart_rule(rule, path, idx, issues));
    }
    total
}

fn validate_smart_rule(
    rule: &SmartPlaylistRule,
    slst_path: &str,
    idx: usize,
    issues: &mut Vec<FramingIssue>,
) -> u64 {
    let child_size = match &rule.child {
        SmartRuleChild::Nested(nested) => {
            let nested_path = format!("{slst_path}.rules[{idx}].nested");
            validate_slst(nested, &nested_path, issues)
        }
        SmartRuleChild::Arguments(_) => 68,
        SmartRuleChild::StringUtf16Be { raw_bytes } => usize_to_u64(raw_bytes.len()),
        SmartRuleChild::Raw(raw_bytes) => usize_to_u64(raw_bytes.len()),
    };
    check_eq(
        issues,
        || format!("{slst_path}.rules[{idx}]"),
        "child_size",
        u64::from(rule.child_size),
        child_size,
    );
    56u64.saturating_add(child_size)
}

fn validate_boma(
    boma: &BomaSection,
    parent_path: &str,
    idx: usize,
    issues: &mut Vec<FramingIssue>,
) -> u64 {
    let header_actual = 16u64.saturating_add(usize_to_u64(boma.unk_16_end.len()));
    check_eq(
        issues,
        || format!("{parent_path}.bomas[{idx}]"),
        "header_size",
        u64::from(boma.header_size),
        header_actual,
    );

    let payload_actual = match &boma.payload {
        BomaPayload::TrackNumerics(n) => 364u64.saturating_add(usize_to_u64(n.unk_tail.len())),
        BomaPayload::TrackPlaysSkips(p) => 52u64.saturating_add(usize_to_u64(p.unk_tail.len())),
        BomaPayload::VideoInfo(v) => 84u64.saturating_add(usize_to_u64(v.unk_tail.len())),
        BomaPayload::PlaylistItem(ipfa) => {
            let actual = 52u64.saturating_add(usize_to_u64(ipfa.unk_52_end.len()));
            check_eq(
                issues,
                || format!("{parent_path}.bomas[{idx}].ipfa"),
                "section_size",
                u64::from(ipfa.section_size),
                actual,
            );
            actual
        }
        BomaPayload::PlaylistItemCompact(ipfa) => {
            let actual = 24u64.saturating_add(usize_to_u64(ipfa.unk_24_end.len()));
            check_eq(
                issues,
                || format!("{parent_path}.bomas[{idx}].IPfa"),
                "section_size",
                u64::from(ipfa.section_size),
                actual,
            );
            actual
        }
        BomaPayload::SmartPlaylistOptions(opts) => {
            112u64.saturating_add(usize_to_u64(opts.unk_tail.len()))
        }
        BomaPayload::SmartPlaylistRules(slst) => {
            let slst_path = format!("{parent_path}.bomas[{idx}].slst");
            validate_slst(slst, &slst_path, issues)
        }
        BomaPayload::StringSection(s) => {
            let raw_len = usize_to_u64(s.raw_string_bytes.len());
            check_eq(
                issues,
                || format!("{parent_path}.bomas[{idx}].string"),
                "string_byte_len",
                u64::from(s.string_byte_len),
                raw_len,
            );
            16u64.saturating_add(raw_len)
        }
        BomaPayload::RawStringUtf8 { raw_bytes }
        | BomaPayload::RawStringUtf16Le { raw_bytes }
        | BomaPayload::Book { raw_bytes, .. }
        | BomaPayload::BinaryPlist { raw_bytes, .. }
        | BomaPayload::Unknown { raw_bytes, .. } => usize_to_u64(raw_bytes.len()),
    };

    let total_actual = header_actual.saturating_add(payload_actual);
    check_eq(
        issues,
        || format!("{parent_path}.bomas[{idx}]"),
        "total_size",
        u64::from(boma.total_size),
        total_actual,
    );
    total_actual
}

fn validate_bomas(bomas: &[BomaSection], parent_path: &str, issues: &mut Vec<FramingIssue>) -> u64 {
    let mut total = 0u64;
    for (idx, boma) in bomas.iter().enumerate() {
        total = total.saturating_add(validate_boma(boma, parent_path, idx, issues));
    }
    total
}

fn validate_plma(plma: &LibraryMasterSection, path: &str, issues: &mut Vec<FramingIssue>) -> u64 {
    let header_actual = validate_plma_header(&plma.header, path, issues);
    check_eq(
        issues,
        || path.to_owned(),
        "boma_count",
        u64::from(plma.header.boma_count),
        usize_to_u64(plma.bomas.len()),
    );
    header_actual.saturating_add(validate_bomas(&plma.bomas, path, issues))
}

fn validate_album_item(album: &AlbumItem, path: &str, issues: &mut Vec<FramingIssue>) -> u64 {
    let header_actual = validate_album_header(&album.header, path, issues);
    check_eq(
        issues,
        || path.to_owned(),
        "boma_count",
        u64::from(album.header.boma_count),
        usize_to_u64(album.bomas.len()),
    );
    let total_actual = header_actual.saturating_add(validate_bomas(&album.bomas, path, issues));
    check_eq(
        issues,
        || path.to_owned(),
        "total_size",
        u64::from(album.header.total_size),
        total_actual,
    );
    total_actual
}

fn validate_album_list(list: &AlbumListSection, path: &str, issues: &mut Vec<FramingIssue>) -> u64 {
    let header_actual = 12u64.saturating_add(usize_to_u64(list.header.unk_12_end.len()));
    check_eq(
        issues,
        || path.to_owned(),
        "header_size",
        u64::from(list.header.header_size),
        header_actual,
    );
    check_eq(
        issues,
        || path.to_owned(),
        "album_count",
        u64::from(list.header.album_count),
        usize_to_u64(list.albums.len()),
    );
    let mut total = header_actual;
    for (idx, album) in list.albums.iter().enumerate() {
        let item_path = format!("{path}.albums[{idx}]");
        total = total.saturating_add(validate_album_item(album, &item_path, issues));
    }
    total
}

fn validate_artist_item(artist: &ArtistItem, path: &str, issues: &mut Vec<FramingIssue>) -> u64 {
    let header_actual = validate_artist_header(&artist.header, path, issues);
    check_eq(
        issues,
        || path.to_owned(),
        "boma_count",
        u64::from(artist.header.boma_count),
        usize_to_u64(artist.bomas.len()),
    );
    let total_actual = header_actual.saturating_add(validate_bomas(&artist.bomas, path, issues));
    check_eq(
        issues,
        || path.to_owned(),
        "total_size",
        u64::from(artist.header.total_size),
        total_actual,
    );
    total_actual
}

fn validate_artist_list(
    list: &ArtistListSection,
    path: &str,
    issues: &mut Vec<FramingIssue>,
) -> u64 {
    let header_actual = 12u64.saturating_add(usize_to_u64(list.header.unk_12_end.len()));
    check_eq(
        issues,
        || path.to_owned(),
        "header_size",
        u64::from(list.header.header_size),
        header_actual,
    );
    check_eq(
        issues,
        || path.to_owned(),
        "artist_count",
        u64::from(list.header.artist_count),
        usize_to_u64(list.artists.len()),
    );
    let mut total = header_actual;
    for (idx, artist) in list.artists.iter().enumerate() {
        let item_path = format!("{path}.artists[{idx}]");
        total = total.saturating_add(validate_artist_item(artist, &item_path, issues));
    }
    total
}

fn validate_track_item(track: &TrackItem, path: &str, issues: &mut Vec<FramingIssue>) -> u64 {
    let header_actual = 376u64.saturating_add(usize_to_u64(track.header.extra_bytes.len()));
    check_eq(
        issues,
        || path.to_owned(),
        "header_size",
        u64::from(track.header.header_size),
        header_actual,
    );
    check_eq(
        issues,
        || path.to_owned(),
        "boma_count",
        u64::from(track.header.boma_count),
        usize_to_u64(track.bomas.len()),
    );
    let total_actual = header_actual.saturating_add(validate_bomas(&track.bomas, path, issues));
    check_eq(
        issues,
        || path.to_owned(),
        "total_size",
        u64::from(track.header.total_size),
        total_actual,
    );
    total_actual
}

fn validate_track_list(list: &TrackListSection, path: &str, issues: &mut Vec<FramingIssue>) -> u64 {
    let header_actual = 12u64.saturating_add(usize_to_u64(list.header.unk_12_end.len()));
    check_eq(
        issues,
        || path.to_owned(),
        "header_size",
        u64::from(list.header.header_size),
        header_actual,
    );
    check_eq(
        issues,
        || path.to_owned(),
        "track_count",
        u64::from(list.header.track_count),
        usize_to_u64(list.tracks.len()),
    );
    let mut total = header_actual;
    for (idx, track) in list.tracks.iter().enumerate() {
        let item_path = format!("{path}.tracks[{idx}]");
        total = total.saturating_add(validate_track_item(track, &item_path, issues));
    }
    total
}

fn validate_playlist_item(
    playlist: &PlaylistItem,
    path: &str,
    issues: &mut Vec<FramingIssue>,
) -> u64 {
    let header_actual = validate_playlist_header(&playlist.header, path, issues);
    check_eq(
        issues,
        || path.to_owned(),
        "boma_count",
        u64::from(playlist.header.boma_count),
        usize_to_u64(playlist.bomas.len()),
    );
    let ipfa_count = playlist
        .bomas
        .iter()
        .filter(|b| {
            matches!(
                b.payload,
                BomaPayload::PlaylistItem(_) | BomaPayload::PlaylistItemCompact(_)
            )
        })
        .count();
    check_eq(
        issues,
        || path.to_owned(),
        "track_count",
        u64::from(playlist.header.track_count),
        usize_to_u64(ipfa_count),
    );
    let total_actual = header_actual.saturating_add(validate_bomas(&playlist.bomas, path, issues));
    check_eq(
        issues,
        || path.to_owned(),
        "total_size",
        u64::from(playlist.header.total_size),
        total_actual,
    );
    total_actual
}

fn validate_playlist_list(
    list: &PlaylistListSection,
    path: &str,
    issues: &mut Vec<FramingIssue>,
) -> u64 {
    let header_actual = 12u64.saturating_add(usize_to_u64(list.header.unk_12_end.len()));
    check_eq(
        issues,
        || path.to_owned(),
        "header_size",
        u64::from(list.header.header_size),
        header_actual,
    );
    check_eq(
        issues,
        || path.to_owned(),
        "playlist_count",
        u64::from(list.header.playlist_count),
        usize_to_u64(list.playlists.len()),
    );
    let mut total = header_actual;
    for (idx, playlist) in list.playlists.iter().enumerate() {
        let item_path = format!("{path}.playlists[{idx}]");
        total = total.saturating_add(validate_playlist_item(playlist, &item_path, issues));
    }
    total
}

fn validate_cloud_deletion_list(
    list: &CloudDeletionListSection,
    path: &str,
    issues: &mut Vec<FramingIssue>,
) -> u64 {
    let header_actual = 12u64.saturating_add(usize_to_u64(list.header.unk_12_end.len()));
    check_eq(
        issues,
        || path.to_owned(),
        "header_size",
        u64::from(list.header.header_size),
        header_actual,
    );
    check_eq(
        issues,
        || path.to_owned(),
        "item_count",
        u64::from(list.header.item_count),
        usize_to_u64(list.items.len()),
    );
    let mut total = header_actual;
    for (idx, item) in list.items.iter().enumerate() {
        let item_actual = 24u64.saturating_add(usize_to_u64(item.unk_24_end.len()));
        check_eq(
            issues,
            || format!("{path}.items[{idx}]"),
            "section_size",
            u64::from(item.section_size),
            item_actual,
        );
        total = total.saturating_add(item_actual);
    }
    total
}

fn validate_social_item(
    profile: &SocialProfileItem,
    path: &str,
    issues: &mut Vec<FramingIssue>,
) -> u64 {
    let header_actual = 64u64.saturating_add(usize_to_u64(profile.header.unk_64_end.len()));
    check_eq(
        issues,
        || path.to_owned(),
        "header_size",
        u64::from(profile.header.header_size),
        header_actual,
    );
    check_eq(
        issues,
        || path.to_owned(),
        "boma_count",
        u64::from(profile.header.boma_count),
        usize_to_u64(profile.bomas.len()),
    );
    let total_actual = header_actual.saturating_add(validate_bomas(&profile.bomas, path, issues));
    check_eq(
        issues,
        || path.to_owned(),
        "total_size",
        u64::from(profile.header.total_size),
        total_actual,
    );
    total_actual
}

fn validate_social_list(
    list: &SocialProfileListSection,
    path: &str,
    issues: &mut Vec<FramingIssue>,
) -> u64 {
    let header_actual = 12u64.saturating_add(usize_to_u64(list.header.unk_12_end.len()));
    check_eq(
        issues,
        || path.to_owned(),
        "header_size",
        u64::from(list.header.header_size),
        header_actual,
    );
    check_eq(
        issues,
        || path.to_owned(),
        "profile_count",
        u64::from(list.header.profile_count),
        usize_to_u64(list.profiles.len()),
    );
    let mut total = header_actual;
    for (idx, profile) in list.profiles.iter().enumerate() {
        let item_path = format!("{path}.profiles[{idx}]");
        total = total.saturating_add(validate_social_item(profile, &item_path, issues));
    }
    total
}

fn validate_hsma(section: &HsmaSection, idx: usize, issues: &mut Vec<FramingIssue>) {
    let path = format!("sections[{idx}]");
    let header_actual = 24u64.saturating_add(usize_to_u64(section.header.unk_24_end.len()));
    check_eq(
        issues,
        || path.clone(),
        "header_size",
        u64::from(section.header.header_size),
        header_actual,
    );

    let child_actual = match &section.child {
        HsmaChild::InnerHfma(h) => validate_hfma(h, &format!("{path}.inner_hfma"), issues),
        HsmaChild::LibraryMaster(p) => validate_plma(p, &format!("{path}.plma"), issues),
        HsmaChild::AlbumList(l) => validate_album_list(l, &format!("{path}.lama"), issues),
        HsmaChild::ArtistList(l) => validate_artist_list(l, &format!("{path}.lAma"), issues),
        HsmaChild::TrackList(l) => validate_track_list(l, &format!("{path}.ltma"), issues),
        HsmaChild::PlaylistList(l) => validate_playlist_list(l, &format!("{path}.lPma"), issues),
        HsmaChild::PendingCloudDeletions(d) => {
            validate_cloud_deletion_list(d, &format!("{path}.DCma"), issues)
        }
        HsmaChild::SocialProfileList(s) => validate_social_list(s, &format!("{path}.Lsma"), issues),
        HsmaChild::Padding(p) => {
            let actual = 8u64.saturating_add(usize_to_u64(p.raw_bytes.len()));
            check_eq(
                issues,
                || format!("{path}.LPma"),
                "section_size",
                u64::from(p.section_size),
                actual,
            );
            actual
        }
        HsmaChild::Unknown { raw_bytes, .. } | HsmaChild::Skipped { raw_bytes, .. } => {
            usize_to_u64(raw_bytes.len())
        }
    };

    let total_actual = header_actual.saturating_add(child_actual);
    let size_field = if section.header.total_size != 0 {
        "total_size"
    } else {
        "total_size_64"
    };
    check_eq(
        issues,
        || path.clone(),
        size_field,
        section.header.effective_total_size(),
        total_actual,
    );
    if section.header.total_size != 0 && section.header.total_size_64 != 0 {
        check_eq(
            issues,
            || path.clone(),
            "total_size_64",
            section.header.total_size_64,
            total_actual,
        );
    }
}

pub(super) fn validate_raw_library(raw: &RawLibraryFile) -> Vec<FramingIssue> {
    let mut issues = Vec::new();
    validate_hfma(&raw.outer_header, "outer_header", &mut issues);
    check_eq(
        &mut issues,
        || "outer_header".to_owned(),
        "hsma_count",
        u64::from(raw.outer_header.hsma_count),
        usize_to_u64(raw.sections.len()),
    );
    for (idx, section) in raw.sections.iter().enumerate() {
        validate_hsma(section, idx, &mut issues);
    }
    issues
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sections::boma::BomaStringSection;
    use crate::sections::cloud_deletion::{CloudDeletionItem, CloudDeletionListHeader};
    use crate::sections::header::HsmaHeader;
    use crate::sections::playlist::{
        CompactPlaylistTrackItem, PlaylistListHeader, PlaylistTrackItem, SmartPlaylistRuleArguments,
    };
    use crate::sections::track::{TrackItemHeader, TrackListHeader};
    use crate::sections::unknown::{TailBytes, Unknown};
    use crate::sections::{PaddingSection, SectionKind};

    fn make_rush_string_boma(subtype: u32, text: &str) -> BomaSection {
        let raw_string_bytes: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let string_byte_len = u32::try_from(raw_string_bytes.len()).unwrap();
        BomaSection {
            header_size: 20,
            total_size: 20 + 16 + string_byte_len,
            subtype,
            unk_16_end: Unknown::new(TailBytes::from([0u8; 4])),
            payload: BomaPayload::StringSection(BomaStringSection {
                encoding: 1,
                string_byte_len,
                parent_subtype_counter: 1,
                unk_12: Unknown::new(0),
                raw_string_bytes,
            }),
        }
    }

    fn make_rush_smart_playlist_bomas() -> Vec<BomaSection> {
        let nested_rule = SmartPlaylistRule {
            field_id: 0x04,
            comparison_method: 0x0100_0001,
            is_nested_rule_group: 0,
            unk_12_44: Unknown::new([0; 32]),
            unk_44: Unknown::new(0),
            unk_48: Unknown::new(0),
            child_size: 8,
            child: SmartRuleChild::StringUtf16Be {
                raw_bytes: "Rush".encode_utf16().flat_map(u16::to_be_bytes).collect(),
            },
        };
        let nested_slst = SlstSection {
            rule_count: 1,
            rules: vec![nested_rule],
            ..Default::default()
        };
        let nested_slst_len = 136 + 56 + 8;
        let root_slst = SlstSection {
            rule_count: 2,
            rules: vec![
                SmartPlaylistRule {
                    field_id: 0,
                    comparison_method: 0,
                    is_nested_rule_group: 0x0100_0000,
                    unk_12_44: Unknown::new([0; 32]),
                    unk_44: Unknown::new(0),
                    unk_48: Unknown::new(0),
                    child_size: nested_slst_len,
                    child: SmartRuleChild::Nested(Box::new(nested_slst)),
                },
                SmartPlaylistRule {
                    field_id: 0x19,
                    comparison_method: 0x0000_0010,
                    is_nested_rule_group: 0,
                    unk_12_44: Unknown::new([0; 32]),
                    unk_44: Unknown::new(0),
                    unk_48: Unknown::new(0),
                    child_size: 68,
                    child: SmartRuleChild::Arguments(SmartPlaylistRuleArguments::default()),
                },
            ],
            ..Default::default()
        };
        let root_slst_len = 136 + (56 + nested_slst_len) + (56 + 68);
        vec![
            BomaSection {
                header_size: 20,
                total_size: 20 + root_slst_len,
                subtype: 0x00C9,
                unk_16_end: Unknown::new(TailBytes::from([0u8; 4])),
                payload: BomaPayload::SmartPlaylistRules(Box::new(root_slst)),
            },
            BomaSection {
                header_size: 20,
                total_size: 20 + 68,
                subtype: 0x00CE,
                unk_16_end: Unknown::new(TailBytes::from([0u8; 4])),
                payload: BomaPayload::PlaylistItem(PlaylistTrackItem {
                    section_size: 68,
                    unk_52_end: Unknown::new(TailBytes::from([0u8; 16])),
                    ..Default::default()
                }),
            },
            BomaSection {
                header_size: 20,
                total_size: 20 + 32,
                subtype: 0x00DA,
                unk_16_end: Unknown::new(TailBytes::from([0u8; 4])),
                payload: BomaPayload::PlaylistItemCompact(CompactPlaylistTrackItem {
                    section_size: 32,
                    unk_24_end: Unknown::new(TailBytes::from([0u8; 8])),
                    ..Default::default()
                }),
            },
        ]
    }

    fn make_hsma(
        kind: SectionKind,
        use_64: bool,
        child_size: u64,
        child: HsmaChild,
    ) -> HsmaSection {
        let total = 56 + child_size;
        let (total_size, total_size_64) = if use_64 {
            (0, total)
        } else {
            (u32::try_from(total).unwrap(), 0)
        };
        HsmaSection {
            header: HsmaHeader {
                header_size: 56,
                total_size,
                section_kind: u32::from(kind),
                total_size_64,
                unk_24_end: Unknown::new(vec![0; 32]),
            },
            child,
        }
    }

    fn make_rush_track_list() -> (TrackListSection, u64) {
        let title_boma = make_rush_string_boma(0x0002, "Tom Sawyer");
        let track_total = 376 + title_boma.total_size;
        let list = TrackListSection {
            header: TrackListHeader {
                header_size: 92,
                track_count: 1,
                unk_12_end: Unknown::new(vec![0; 80]),
            },
            tracks: vec![TrackItem {
                header: TrackItemHeader {
                    header_size: 376,
                    total_size: track_total,
                    boma_count: 1,
                    track_persistent_id: 0x2112_0000_0000_0001,
                    ..Default::default()
                },
                bomas: vec![title_boma],
            }],
        };
        (list, 92 + u64::from(track_total))
    }

    fn make_valid_rush_library() -> RawLibraryFile {
        let (track_list, track_list_size) = make_rush_track_list();
        let playlist_bomas = make_rush_smart_playlist_bomas();
        let pl_bomas_len: u32 = playlist_bomas.iter().map(|b| b.total_size).sum();
        let playlist_list = PlaylistListSection {
            header: PlaylistListHeader {
                header_size: 92,
                playlist_count: 1,
                unk_12_end: Unknown::new(vec![0; 80]),
            },
            playlists: vec![PlaylistItem {
                header: PlaylistItemHeader {
                    header_size: 324,
                    total_size: 324 + pl_bomas_len,
                    boma_count: 3,
                    track_count: 2,
                    ..Default::default()
                },
                bomas: playlist_bomas,
            }],
        };
        let dcma = CloudDeletionListSection {
            header: CloudDeletionListHeader {
                header_size: 12,
                item_count: 1,
                unk_12_end: Unknown::new(Vec::new()),
            },
            items: vec![CloudDeletionItem {
                section_size: 40,
                unk_24_end: Unknown::new(vec![0; 16]),
                ..Default::default()
            }],
        };
        let padding = PaddingSection {
            section_size: 16,
            raw_bytes: Unknown::new(vec![0; 8]),
        };

        RawLibraryFile {
            outer_header: HfmaHeader {
                header_size: 160,
                major_version: 23,
                minor_version: 1,
                hsma_count: 4,
                ..Default::default()
            },
            sections: vec![
                make_hsma(
                    SectionKind::TrackList,
                    true,
                    track_list_size,
                    HsmaChild::TrackList(track_list),
                ),
                make_hsma(
                    SectionKind::PlaylistList,
                    false,
                    92 + 324 + u64::from(pl_bomas_len),
                    HsmaChild::PlaylistList(playlist_list),
                ),
                make_hsma(
                    SectionKind::PendingCloudDeletions,
                    true,
                    12 + 40,
                    HsmaChild::PendingCloudDeletions(dcma),
                ),
                make_hsma(SectionKind::Padding, true, 16, HsmaChild::Padding(padding)),
            ],
            trailing_bytes: Unknown::new(Vec::new()),
        }
    }

    #[test]
    fn valid_rush_library_reports_no_framing_issues() {
        let raw = make_valid_rush_library();
        assert_eq!(raw.validate_framing(), Vec::new());

        let bytes = raw.to_raw_bytes().expect("serialize valid library");
        let reparsed = RawLibraryFile::from_raw_bytes(&bytes).expect("reparse valid library");
        assert_eq!(reparsed.validate_framing(), Vec::new());
    }

    #[test]
    fn detects_framing_mismatches_across_headers_bomas_slst_and_items() {
        let mut raw = make_valid_rush_library();

        // 1. outer_header.header_size and hsma_count
        raw.outer_header.header_size = 164;
        raw.outer_header.hsma_count = 9;

        // 2. Resize a track title boma without updating string_byte_len / boma.total_size / itma.total_size / hsma.total_size_64
        if let HsmaChild::TrackList(tl) = &mut raw.sections[0].child {
            tl.header.track_count = 2;
            let track = &mut tl.tracks[0];
            track.header.boma_count = 3;
            if let BomaPayload::StringSection(s) = &mut track.bomas[0].payload {
                s.raw_string_bytes.extend_from_slice(&[0x21, 0x00]); // +2 bytes
            }
        }

        // 3. Playlist track_count, ipfa/IPfa section_size, nested SLst rule_count & child_size, and conflicting hsma total_size_64
        raw.sections[1].header.total_size_64 = 999;
        if let HsmaChild::PlaylistList(pl) = &mut raw.sections[1].child {
            let p = &mut pl.playlists[0];
            p.header.track_count = 99;
            if let BomaPayload::SmartPlaylistRules(slst) = &mut p.bomas[0].payload {
                slst.rule_count = 1;
                slst.rules[0].child_size = 10;
                if let SmartRuleChild::Nested(nested) = &mut slst.rules[0].child {
                    nested.rules[0].child_size = 2;
                }
            }
            if let BomaPayload::PlaylistItem(ipfa) = &mut p.bomas[1].payload {
                ipfa.section_size = 60;
            }
            if let BomaPayload::PlaylistItemCompact(ipfa) = &mut p.bomas[2].payload {
                ipfa.section_size = 28;
            }
        }

        // 4. dCma and LPma section_size
        if let HsmaChild::PendingCloudDeletions(dcma) = &mut raw.sections[2].child {
            dcma.items[0].section_size = 24;
        }
        if let HsmaChild::Padding(pad) = &mut raw.sections[3].child {
            pad.section_size = 8;
        }

        let issues = raw.validate_framing();
        let pairs: Vec<(&str, &str)> = issues.iter().map(|i| (i.path.as_str(), i.field)).collect();

        for expected in [
            ("outer_header", "header_size"),
            ("outer_header", "hsma_count"),
            ("sections[0].ltma", "track_count"),
            ("sections[0].ltma.tracks[0]", "boma_count"),
            (
                "sections[0].ltma.tracks[0].bomas[0].string",
                "string_byte_len",
            ),
            ("sections[0].ltma.tracks[0].bomas[0]", "total_size"),
            ("sections[0].ltma.tracks[0]", "total_size"),
            ("sections[0]", "total_size_64"),
            ("sections[1].lPma.playlists[0]", "track_count"),
            ("sections[1].lPma.playlists[0].bomas[0].slst", "rule_count"),
            (
                "sections[1].lPma.playlists[0].bomas[0].slst.rules[0].nested.rules[0]",
                "child_size",
            ),
            (
                "sections[1].lPma.playlists[0].bomas[0].slst.rules[0]",
                "child_size",
            ),
            (
                "sections[1].lPma.playlists[0].bomas[1].ipfa",
                "section_size",
            ),
            (
                "sections[1].lPma.playlists[0].bomas[2].IPfa",
                "section_size",
            ),
            ("sections[1]", "total_size_64"),
            ("sections[2].DCma.items[0]", "section_size"),
            ("sections[3].LPma", "section_size"),
        ] {
            assert!(
                pairs.contains(&expected),
                "missing expected issue {expected:?} in {issues:?}"
            );
        }

        assert_eq!(
            issues[0].to_string(),
            "outer_header.header_size: declared 164, actual 160"
        );
    }

    #[cfg(feature = "serde")]
    #[test]
    fn framing_issue_serde_round_trip() {
        let issue = FramingIssue {
            path: "sections[0].ltma.tracks[0].bomas[0]".to_owned(),
            field: "total_size",
            declared: 40,
            actual: 42,
        };
        let json = serde_json::to_string(&issue).expect("serialize FramingIssue");
        assert!(json.contains("\"total_size\""));
    }
}
