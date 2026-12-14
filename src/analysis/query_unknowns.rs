use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::str::FromStr;

use anyhow::{Result, bail};
use serde::Serialize;

use musicdb::PersistentId;
use musicdb::model::{Album, Artist, Library, Playlist, SocialProfile, Track};
use musicdb::sections::{
    BomaPayloadKind, BomaSubtype, HsmaChild, RawLibraryFile, SectionKind, Unknown, UnknownContext,
    UnknownEntity, UnknownSection, UnknownSpan, UnknownValue, UnknownVisitor, VisitUnknowns,
};

/// Field-level zero filter for `--list-fields`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum FieldListFilter {
    /// List all observed unknown fields with non-empty instances.
    #[default]
    All,
    /// List only fields with at least one non-zero instance (`--nonzero`).
    NonZero,
    /// List only fields where every observed instance is zero (`--only-zeros`).
    OnlyZeros,
}

/// Occurrence-level value / zero filter for query mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ValuePredicate {
    /// Match a specific decimal, signed, hex, byte-hex, or exact formatted value (`-v`).
    Exact(String),
    /// Exclude zero / all-zero occurrences (`--nonzero`).
    NonZero,
    /// Include zero occurrences even in multi-field or entity-only queries (`--include-zero`).
    IncludeZero,
    /// Include only zero / all-zero occurrences (`--only-zeros`).
    OnlyZeros,
}

/// Output layout for occurrence queries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum OutputLayout {
    /// Group by field/value (when `--field` is given) or by entity (when only `--entity` is given).
    #[default]
    Grouped,
    /// Flat list of matching occurrences (`--flat`).
    Flat,
}

/// Cap on displayed examples or sample tracks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Limit {
    /// Show at most `N` items.
    Capped(usize),
    /// Show all items without truncation (`--all`).
    Unlimited,
}

/// Validated `query-unknowns` command where mutually exclusive CLI combinations are unrepresentable.
#[derive(Debug, Clone)]
pub(crate) enum QueryCommand {
    /// List observed unknown fields matching optional `--field`, `--entity`, and zero filter.
    ListFields {
        field: Option<String>,
        entity: Option<String>,
        zero_filter: FieldListFilter,
    },
    /// Query unknown field occurrences with entity context.
    Query {
        field: Option<String>,
        entity: Option<String>,
        value_filter: Option<ValuePredicate>,
        layout: OutputLayout,
        examples: Option<Limit>,
        tracks: Limit,
    },
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires fn(&T) -> bool signature"
)]
fn is_zero_usize(n: &usize) -> bool {
    *n == 0
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct QueryUnknownsReport {
    pub(crate) zero_filter_mode: String,
    pub(crate) field_filter: Option<String>,
    pub(crate) entity_filter: Option<String>,
    pub(crate) value_filter: Option<String>,
    pub(crate) results: QueryResults,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "mode")]
pub(crate) enum QueryResults {
    FieldList {
        fields: Vec<FieldListing>,
    },
    GroupedByValue {
        fields: Vec<FieldQueryGroup>,
        #[serde(default, skip_serializing_if = "is_zero_usize")]
        empty_tail_instances: usize,
    },
    GroupedByEntity {
        entities: Vec<EntityQueryResult>,
    },
    Flat {
        total_matches: usize,
        shown: usize,
        truncated: usize,
        matches: Vec<FlatOccurrence>,
    },
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct FieldListing {
    pub(crate) section: String,
    pub(crate) field_name: String,
    pub(crate) span: String,
    pub(crate) struct_aliases: Vec<String>,
    pub(crate) total_instances: usize,
    pub(crate) nonzero_instances: usize,
    pub(crate) distinct_nonzero_count: usize,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct FieldQueryGroup {
    pub(crate) section: String,
    pub(crate) field_name: String,
    pub(crate) offset_info: String,
    pub(crate) struct_aliases: Vec<String>,
    pub(crate) total_instances: usize,
    pub(crate) nonzero_instances: usize,
    pub(crate) matched_instances: usize,
    pub(crate) distinct_values: usize,
    pub(crate) buckets: Vec<ValueBucket>,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct ValueBucket {
    pub(crate) value: String,
    pub(crate) is_zero: bool,
    pub(crate) count: usize,
    pub(crate) shown: usize,
    pub(crate) examples: Vec<ContextualOccurrence>,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct ContextualOccurrence {
    pub(crate) subcontext: Option<String>,
    pub(crate) entity: EntityContext,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct EntityQueryResult {
    pub(crate) entity: EntityContext,
    pub(crate) fields: Vec<EntityFieldHit>,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct EntityFieldHit {
    pub(crate) section: String,
    pub(crate) field_name: String,
    pub(crate) offset_info: String,
    pub(crate) subcontext: Option<String>,
    pub(crate) value: String,
    pub(crate) is_zero: bool,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct FlatOccurrence {
    pub(crate) section: String,
    pub(crate) field_name: String,
    pub(crate) offset_info: String,
    pub(crate) subcontext: Option<String>,
    pub(crate) value: String,
    pub(crate) is_zero: bool,
    pub(crate) entity: EntityContext,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct TrackRefSummary {
    pub(crate) persistent_id: String,
    pub(crate) disc_number: u16,
    pub(crate) track_number: u16,
    pub(crate) title: Option<String>,
    pub(crate) artist: Option<String>,
    pub(crate) playlist_only: bool,
    pub(crate) cloud_status: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "entity_type")]
pub(crate) enum EntityContext {
    Library {
        persistent_id: String,
        app_version: String,
        format_version: String,
        tracks: usize,
        albums: usize,
        artists: usize,
        playlists: usize,
    },
    Album {
        persistent_id: String,
        title: Option<String>,
        artist: Option<String>,
        album_artist: Option<String>,
        is_compilation: bool,
        playlist_only: bool,
        star_rating: u8,
        first_track_persistent_id: Option<String>,
        apple_music_store_album_id: Option<u64>,
        track_count: usize,
        sample_tracks: Vec<TrackRefSummary>,
        tracks_truncated: usize,
    },
    Track {
        persistent_id: String,
        title: Option<String>,
        artist: Option<String>,
        album: Option<String>,
        album_artist: Option<String>,
        genre: Option<String>,
        year: u32,
        track_number: u16,
        disc_number: u16,
        duration_ms: Option<u32>,
        media_type: String,
        cloud_status: String,
        downloaded_state: String,
        playlist_only: bool,
        stars: u8,
        play_count: Option<u32>,
        skip_count: Option<u32>,
    },
    Artist {
        persistent_id: String,
        name: Option<String>,
        sort_name: Option<String>,
        apple_music_store_artist_id: Option<u64>,
        album_count: usize,
        track_count: usize,
        sample_tracks: Vec<TrackRefSummary>,
        tracks_truncated: usize,
    },
    Playlist {
        persistent_id: String,
        name: Option<String>,
        kind: String,
        share_mode: String,
        is_master: bool,
        is_folder: bool,
        is_smart: bool,
        track_count: usize,
        sample_tracks: Vec<TrackRefSummary>,
        tracks_truncated: usize,
    },
    PlaylistTrack {
        playlist_id: String,
        playlist_name: Option<String>,
        item_index: usize,
        track_id: String,
        track_title: Option<String>,
        track_artist: Option<String>,
        track_album: Option<String>,
    },
    SocialProfile {
        persistent_id: String,
        profile_id: Option<String>,
        name: Option<String>,
        handle: Option<String>,
    },
}

/// CLI Rust-struct and shorthand aliases for each [`UnknownSection`].
const fn section_aliases(sec: UnknownSection) -> Option<&'static [&'static str]> {
    match sec {
        UnknownSection::File => Some(&["RawLibraryFile"]),
        UnknownSection::HfmaOuter | UnknownSection::HfmaInner => Some(&["HfmaHeader", "hfma"]),
        UnknownSection::Hsma => Some(&["HsmaHeader"]),
        UnknownSection::Padding => Some(&["PaddingSection"]),
        UnknownSection::LibraryMaster => Some(&["LibraryMasterHeader", "LibraryMasterSection"]),
        UnknownSection::AlbumList => Some(&["AlbumListHeader"]),
        UnknownSection::AlbumItem => Some(&["AlbumItemHeader", "AlbumItem"]),
        UnknownSection::ArtistList => Some(&["ArtistListHeader"]),
        UnknownSection::ArtistItem => Some(&["ArtistItemHeader", "ArtistItem"]),
        UnknownSection::TrackList => Some(&["TrackListHeader"]),
        UnknownSection::TrackItem => Some(&["TrackItemHeader", "TrackItem"]),
        UnknownSection::TrackNumerics => Some(&["TrackNumerics"]),
        UnknownSection::TrackPlaysSkips => Some(&["TrackPlaysSkips"]),
        UnknownSection::VideoInfo => Some(&["VideoInfo"]),
        UnknownSection::PlaylistList => Some(&["PlaylistListHeader"]),
        UnknownSection::PlaylistItem => Some(&["PlaylistItemHeader", "PlaylistItem"]),
        UnknownSection::PlaylistTrack => Some(&["PlaylistTrackItem"]),
        UnknownSection::CompactPlaylistTrack => Some(&["CompactPlaylistTrackItem"]),
        UnknownSection::SmartPlaylistOptions => Some(&["SmartPlaylistOptions"]),
        UnknownSection::Slst => Some(&["SlstSection"]),
        UnknownSection::SmartPlaylistRule => Some(&["SmartPlaylistRule"]),
        UnknownSection::SmartPlaylistRuleArguments => Some(&["SmartPlaylistRuleArguments"]),
        UnknownSection::CloudDeletionList => {
            Some(&["CloudDeletionListHeader", "CloudDeletionListSection"])
        }
        UnknownSection::CloudDeletionItem => Some(&["CloudDeletionItem"]),
        UnknownSection::SocialProfileList => Some(&["SocialProfileListHeader"]),
        UnknownSection::SocialProfileItem => {
            Some(&["SocialProfileItemHeader", "SocialProfileItem"])
        }
        UnknownSection::BomaString => Some(&["BomaStringSection"]),
        UnknownSection::Boma
        | UnknownSection::PlmaBoma
        | UnknownSection::IamaBoma
        | UnknownSection::IAmaBoma
        | UnknownSection::ItmaBoma
        | UnknownSection::LpmaBoma
        | UnknownSection::IsmaBoma => Some(&["BomaSection", "boma"]),
        _ => None,
    }
}

fn struct_aliases_for_section(section: UnknownSection) -> Vec<String> {
    section_aliases(section)
        .unwrap_or(&[])
        .iter()
        .map(|s| (*s).to_string())
        .collect()
}

fn all_boma_sections() -> Vec<UnknownSection> {
    UnknownSection::ALL
        .iter()
        .copied()
        .filter(|s| *s == UnknownSection::Boma || s.boma_parent().is_some())
        .collect()
}

fn try_resolve_section_or_alias(name: &str) -> Result<Option<Vec<UnknownSection>>> {
    if name == "boma" || name == "*::boma" {
        return Ok(Some(all_boma_sections()));
    }
    if let Some(&canonical) = UnknownSection::ALL.iter().find(|s| s.as_str() == name) {
        return Ok(Some(vec![canonical]));
    }

    let exact_alias: Vec<UnknownSection> = UnknownSection::ALL
        .iter()
        .copied()
        .filter(|s| section_aliases(*s).unwrap_or(&[]).contains(&name))
        .collect();
    if !exact_alias.is_empty() {
        return Ok(Some(exact_alias));
    }

    let ci_canon: Vec<&'static str> = UnknownSection::ALL
        .iter()
        .map(|s| s.as_str())
        .filter(|s| s.eq_ignore_ascii_case(name))
        .collect();
    if !ci_canon.is_empty() {
        bail!(
            "unknown section `{name}` (canonical section names are case-sensitive; did you mean {}?)",
            ci_canon.join(" or ")
        );
    }

    let mut ci_alias_names: Vec<&'static str> = Vec::new();
    for &sec in UnknownSection::ALL {
        for &alias in section_aliases(sec).unwrap_or(&[]) {
            if alias.eq_ignore_ascii_case(name) && !ci_alias_names.contains(&alias) {
                ci_alias_names.push(alias);
            }
        }
    }
    if ci_alias_names.len() == 1
        && let Some(&matched) = ci_alias_names.first()
    {
        let secs: Vec<UnknownSection> = UnknownSection::ALL
            .iter()
            .copied()
            .filter(|s| section_aliases(*s).unwrap_or(&[]).contains(&matched))
            .collect();
        return Ok(Some(secs));
    }
    if ci_alias_names.len() > 1 {
        bail!(
            "ambiguous section alias `{name}`; did you mean {}?",
            ci_alias_names.join(" or ")
        );
    }

    Ok(None)
}

fn resolve_section_or_alias(name: &str) -> Result<Vec<UnknownSection>> {
    match try_resolve_section_or_alias(name)? {
        Some(secs) => Ok(secs),
        None => bail!(
            "unknown section or struct alias `{name}`; run with `--list-fields` to see available sections"
        ),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum BomaSubtypeFilter {
    All,
    Exact(u32),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum FieldSelector {
    AllFields,
    SectionField {
        sections: Vec<UnknownSection>,
        field: String,
    },
    SectionAll {
        sections: Vec<UnknownSection>,
    },
    AnySectionField {
        field: String,
    },
    BareField {
        field: String,
    },
    BomaPayload {
        boma_sections: Option<Vec<UnknownSection>>,
        subtype: BomaSubtypeFilter,
    },
}

impl FieldSelector {
    fn is_single_concrete_field(&self) -> bool {
        matches!(
            self,
            Self::SectionField { .. }
                | Self::BareField { .. }
                | Self::BomaPayload {
                    subtype: BomaSubtypeFilter::Exact(_),
                    ..
                }
        )
    }

    fn matches_unknown_field(&self, section: UnknownSection, field_name: &str) -> bool {
        match self {
            Self::AllFields => true,
            Self::SectionField { sections, field } => {
                sections.contains(&section) && field == field_name
            }
            Self::SectionAll { sections } => sections.contains(&section),
            Self::AnySectionField { field } | Self::BareField { field } => field == field_name,
            Self::BomaPayload { .. } => false,
        }
    }

    fn matches_unhandled_boma(&self, boma_section: UnknownSection, subtype_val: u32) -> bool {
        match self {
            Self::AllFields => true,
            Self::SectionAll { sections } => sections.contains(&boma_section),
            Self::BomaPayload {
                boma_sections,
                subtype,
            } => {
                let parent_ok = boma_sections
                    .as_ref()
                    .is_none_or(|bs| bs.contains(&boma_section));
                let subtype_ok = match subtype {
                    BomaSubtypeFilter::All => true,
                    BomaSubtypeFilter::Exact(s) => *s == subtype_val,
                };
                parent_ok && subtype_ok
            }
            _ => false,
        }
    }
}

fn parse_boma_subtype(raw: &str) -> Result<BomaSubtypeFilter> {
    let trimmed = raw.trim();
    if trimmed == "*" {
        return Ok(BomaSubtypeFilter::All);
    }
    if let Some(hex_str) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
    {
        let val = u32::from_str_radix(hex_str, 16)
            .map_err(|_| anyhow::anyhow!("invalid hex boma subtype `{trimmed}`"))?;
        return Ok(BomaSubtypeFilter::Exact(val));
    }
    if trimmed.chars().any(|c| matches!(c, 'a'..='f' | 'A'..='F')) {
        let val = u32::from_str_radix(trimmed, 16)
            .map_err(|_| anyhow::anyhow!("invalid hex boma subtype `{trimmed}`"))?;
        return Ok(BomaSubtypeFilter::Exact(val));
    }
    let val = trimmed
        .parse::<u32>()
        .map_err(|_| anyhow::anyhow!("invalid boma subtype `{trimmed}`"))?;
    Ok(BomaSubtypeFilter::Exact(val))
}

fn find_boma_sep(raw: &str) -> Option<(usize, usize, char)> {
    for (idx, _) in raw.match_indices("::") {
        let after = raw.get(idx + 2..)?;
        if after.len() >= 5 && after.get(..4)?.eq_ignore_ascii_case("boma") {
            let delim = after.as_bytes().get(4).copied()?;
            if delim == b'.' || delim == b':' {
                return Some((idx, idx + 7, char::from(delim)));
            }
        }
    }
    None
}

fn parse_parent_boma_selector(raw: &str) -> Result<Option<FieldSelector>> {
    let Some((pos, rest_start, delim)) = find_boma_sep(raw) else {
        return Ok(None);
    };
    let parent_raw = raw.get(..pos).unwrap_or_default();
    let sub_raw = raw.get(rest_start..).unwrap_or_default().trim();
    // Keep `parent::boma.*` routed to `SectionAll` so it covers both `unk_16_end`
    // and unhandled `boma` payloads, while `parent::boma:*` scopes to payloads.
    if sub_raw == "*" && delim == '.' {
        return Ok(None);
    }
    let Ok(subtype) = parse_boma_subtype(sub_raw) else {
        return Ok(None);
    };
    let boma_sections = if parent_raw == "*" {
        None
    } else {
        let parents = resolve_section_or_alias(parent_raw)?;
        let mapped: Vec<UnknownSection> = parents
            .into_iter()
            .map(UnknownSection::boma_child)
            .filter(|s| s.boma_parent().is_some())
            .collect();
        if mapped.is_empty() {
            bail!("section `{parent_raw}` does not own child `boma` containers");
        }
        Some(mapped)
    };
    Ok(Some(FieldSelector::BomaPayload {
        boma_sections,
        subtype,
    }))
}

fn parse_field_selector(raw: &str) -> Result<FieldSelector> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        bail!("field selector cannot be empty");
    }
    if let Some(rest) = trimmed
        .get(..5)
        .filter(|p| p.eq_ignore_ascii_case("boma:"))
        .and_then(|_| trimmed.get(5..))
        .filter(|rest| !rest.starts_with(':'))
    {
        return Ok(FieldSelector::BomaPayload {
            boma_sections: None,
            subtype: parse_boma_subtype(rest)?,
        });
    }
    if let Some(sel) = parse_parent_boma_selector(trimmed)? {
        return Ok(sel);
    }
    if let Some(hex_str) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        && let Ok(sub) = u32::from_str_radix(hex_str, 16)
    {
        return Ok(FieldSelector::BomaPayload {
            boma_sections: None,
            subtype: BomaSubtypeFilter::Exact(sub),
        });
    }
    if let Some((sec_part, field_part)) = trimmed.rsplit_once('.') {
        if field_part.is_empty() {
            bail!("field selector `{trimmed}` is missing a field name after `.`");
        }
        if sec_part == "*" {
            return Ok(if field_part == "*" {
                FieldSelector::AllFields
            } else {
                FieldSelector::AnySectionField {
                    field: field_part.to_string(),
                }
            });
        }
        let sections = resolve_section_or_alias(sec_part)?;
        return Ok(if field_part == "*" {
            FieldSelector::SectionAll { sections }
        } else {
            FieldSelector::SectionField {
                sections,
                field: field_part.to_string(),
            }
        });
    }
    if trimmed == "*" {
        return Ok(FieldSelector::AllFields);
    }
    if let Some(sections) = try_resolve_section_or_alias(trimmed)? {
        return Ok(FieldSelector::SectionAll { sections });
    }
    if let Some((left, right)) = trimmed.rsplit_once("::")
        && !matches!(right, "str" | "boma")
        && let Some(sections) = try_resolve_section_or_alias(left)?
    {
        return Ok(if right == "*" {
            FieldSelector::SectionAll { sections }
        } else {
            FieldSelector::SectionField {
                sections,
                field: right.to_string(),
            }
        });
    }
    Ok(FieldSelector::BareField {
        field: trimmed.to_string(),
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EntityScope {
    Any,
    Library,
    Album,
    Artist,
    Track,
    Playlist,
    Profile,
}

struct EntityFilter {
    scope: EntityScope,
    include_library: bool,
    matching_albums: HashSet<PersistentId>,
    matching_artists: HashSet<PersistentId>,
    matching_tracks: HashSet<PersistentId>,
    matching_playlists: HashSet<PersistentId>,
    matching_profiles: HashSet<PersistentId>,
}

fn contains_ci(opt: Option<&str>, needle_lower: &str) -> bool {
    !needle_lower.is_empty() && opt.is_some_and(|s| s.to_lowercase().contains(needle_lower))
}

impl EntityFilter {
    fn from_query(raw: &str, lib: &Library) -> Result<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            bail!("entity filter cannot be empty");
        }
        let (scope, query) = if trimmed.eq_ignore_ascii_case("library") {
            (EntityScope::Library, "")
        } else if let Some((prefix, rest)) = trimmed.split_once(':') {
            match prefix.to_ascii_lowercase().as_str() {
                "album" => (EntityScope::Album, rest),
                "artist" => (EntityScope::Artist, rest),
                "track" => (EntityScope::Track, rest),
                "playlist" => (EntityScope::Playlist, rest),
                "profile" => (EntityScope::Profile, rest),
                "library" => (EntityScope::Library, rest),
                _ => (EntityScope::Any, trimmed),
            }
        } else {
            (EntityScope::Any, trimmed)
        };

        let query_trimmed = query.trim();
        if scope != EntityScope::Library && query_trimmed.is_empty() {
            bail!("entity filter `{trimmed}` is missing a search query after `:`");
        }
        let pid = PersistentId::from_str(query_trimmed).ok();
        let needle_lower = query_trimmed.to_lowercase();

        let include_library = match scope {
            EntityScope::Library => {
                needle_lower.is_empty()
                    || needle_lower == "library"
                    || pid == Some(lib.metadata.persistent_id)
            }
            EntityScope::Any => {
                needle_lower == "library" || pid == Some(lib.metadata.persistent_id)
            }
            _ => false,
        };

        let mut matching_albums = HashSet::new();
        if matches!(scope, EntityScope::Any | EntityScope::Album) {
            matching_albums = Self::collect_albums(lib, pid, &needle_lower);
        }

        let mut matching_artists = HashSet::new();
        if matches!(scope, EntityScope::Any | EntityScope::Artist) {
            matching_artists = Self::collect_artists(lib, pid, &needle_lower);
        }

        let mut matching_tracks = HashSet::new();
        if matches!(scope, EntityScope::Any | EntityScope::Track) {
            matching_tracks = Self::collect_tracks(lib, pid, &needle_lower);
        }

        let mut matching_playlists = HashSet::new();
        if matches!(scope, EntityScope::Any | EntityScope::Playlist) {
            matching_playlists = Self::collect_playlists(lib, pid, &needle_lower);
        }

        let mut matching_profiles = HashSet::new();
        if matches!(scope, EntityScope::Any | EntityScope::Profile) {
            matching_profiles = Self::collect_profiles(lib, pid, &needle_lower);
        }

        Ok(Self {
            scope,
            include_library,
            matching_albums,
            matching_artists,
            matching_tracks,
            matching_playlists,
            matching_profiles,
        })
    }

    fn collect_albums(
        lib: &Library,
        pid: Option<PersistentId>,
        needle_lower: &str,
    ) -> HashSet<PersistentId> {
        lib.albums
            .iter()
            .filter(|a| {
                pid == Some(a.persistent_id)
                    || contains_ci(a.title.as_deref(), needle_lower)
                    || contains_ci(a.artist.as_deref(), needle_lower)
                    || contains_ci(a.album_artist.as_deref(), needle_lower)
            })
            .map(|a| a.persistent_id)
            .collect()
    }

    fn collect_artists(
        lib: &Library,
        pid: Option<PersistentId>,
        needle_lower: &str,
    ) -> HashSet<PersistentId> {
        lib.artists
            .iter()
            .filter(|a| {
                pid == Some(a.persistent_id)
                    || contains_ci(a.name.as_deref(), needle_lower)
                    || contains_ci(a.sort_name.as_deref(), needle_lower)
            })
            .map(|a| a.persistent_id)
            .collect()
    }

    fn collect_tracks(
        lib: &Library,
        pid: Option<PersistentId>,
        needle_lower: &str,
    ) -> HashSet<PersistentId> {
        lib.tracks
            .iter()
            .filter(|t| {
                pid == Some(t.persistent_id)
                    || contains_ci(t.title.as_deref(), needle_lower)
                    || contains_ci(t.artist.as_deref(), needle_lower)
                    || contains_ci(t.album.as_deref(), needle_lower)
            })
            .map(|t| t.persistent_id)
            .collect()
    }

    fn collect_playlists(
        lib: &Library,
        pid: Option<PersistentId>,
        needle_lower: &str,
    ) -> HashSet<PersistentId> {
        lib.playlists
            .iter()
            .filter(|p| {
                pid == Some(p.persistent_id) || contains_ci(p.name.as_deref(), needle_lower)
            })
            .map(|p| p.persistent_id)
            .collect()
    }

    fn collect_profiles(
        lib: &Library,
        pid: Option<PersistentId>,
        needle_lower: &str,
    ) -> HashSet<PersistentId> {
        lib.social_profiles
            .iter()
            .filter(|sp| {
                pid == Some(sp.persistent_id)
                    || contains_ci(sp.name.as_deref(), needle_lower)
                    || contains_ci(sp.handle.as_deref(), needle_lower)
                    || contains_ci(sp.profile_id.as_deref(), needle_lower)
            })
            .map(|sp| sp.persistent_id)
            .collect()
    }

    fn matches_entity(&self, entity: UnknownEntity) -> bool {
        match entity {
            UnknownEntity::Library => self.include_library,
            UnknownEntity::Album(id) => self.matching_albums.contains(&id),
            UnknownEntity::Artist(id) => self.matching_artists.contains(&id),
            UnknownEntity::Track(id) => self.matching_tracks.contains(&id),
            UnknownEntity::Playlist(id) => self.matching_playlists.contains(&id),
            UnknownEntity::PlaylistTrack {
                playlist_id,
                track_id,
                ..
            } => {
                (matches!(self.scope, EntityScope::Any | EntityScope::Playlist)
                    && self.matching_playlists.contains(&playlist_id))
                    || (matches!(self.scope, EntityScope::Any | EntityScope::Track)
                        && self.matching_tracks.contains(&track_id))
            }
            UnknownEntity::SocialProfile(id) => self.matching_profiles.contains(&id),
            other => unreachable!("unhandled UnknownEntity variant in matches_entity: {other:?}"),
        }
    }
}

fn parse_formatted_int(formatted: &str) -> (Option<i128>, Option<u128>) {
    if let Some((dec_part, rest)) = formatted.split_once(" (0x") {
        let dec = dec_part.trim().parse::<i128>().ok();
        let hex = rest
            .strip_suffix(')')
            .and_then(|h| u128::from_str_radix(h, 16).ok());
        return (dec, hex);
    }
    if let Some(hex_part) = formatted
        .strip_prefix("0x")
        .or_else(|| formatted.strip_prefix("0X"))
    {
        let val = u128::from_str_radix(hex_part, 16).ok();
        let dec = val.and_then(|v| i128::try_from(v).ok());
        return (dec, val);
    }
    (None, None)
}

fn matches_value_filter(formatted: &str, filter: &str) -> bool {
    let trimmed = filter.trim();
    if formatted.eq_ignore_ascii_case(trimmed) {
        return true;
    }

    let (fmt_dec, fmt_hex) = parse_formatted_int(formatted);
    if fmt_dec.is_some() || fmt_hex.is_some() {
        if let Some(hex_str) = trimmed
            .strip_prefix("0x")
            .or_else(|| trimmed.strip_prefix("0X"))
        {
            if let Ok(target) = u128::from_str_radix(hex_str, 16) {
                if fmt_hex == Some(target) {
                    return true;
                }
                if let Some(d) = fmt_dec
                    && d >= 0
                    && u128::try_from(d).ok() == Some(target)
                {
                    return true;
                }
            }
        } else if let Ok(target) = trimmed.parse::<i128>() {
            if fmt_dec == Some(target) {
                return true;
            }
            if target >= 0
                && let Some(h) = fmt_hex
                && u128::try_from(target).ok() == Some(h)
            {
                return true;
            }
        }
        return false;
    }

    if formatted.bytes().all(|b| b.is_ascii_hexdigit()) {
        let stripped = trimmed
            .strip_prefix("0x")
            .or_else(|| trimmed.strip_prefix("0X"))
            .unwrap_or(trimmed);
        let norm_filter: String = stripped
            .chars()
            .filter(|c| !c.is_ascii_whitespace() && *c != ':' && *c != '-')
            .collect::<String>()
            .to_ascii_lowercase();
        if !norm_filter.is_empty()
            && norm_filter.bytes().all(|b| b.is_ascii_hexdigit())
            && norm_filter == formatted.to_ascii_lowercase()
        {
            return true;
        }
    }

    false
}

struct LibraryContextBuilder<'a> {
    lib: &'a Library,
    album_tracks: HashMap<PersistentId, Vec<&'a Track>>,
    artist_tracks: HashMap<PersistentId, Vec<&'a Track>>,
    artist_album_counts: HashMap<PersistentId, usize>,
    album_playlist_only: HashMap<PersistentId, bool>,
    tracks_limit: Option<usize>,
    cache: HashMap<UnknownEntity, EntityContext>,
}

impl<'a> LibraryContextBuilder<'a> {
    fn new(raw: &'a RawLibraryFile, lib: &'a Library, tracks_limit: Option<usize>) -> Self {
        let mut album_tracks: HashMap<PersistentId, Vec<&'a Track>> = HashMap::new();
        let mut artist_tracks: HashMap<PersistentId, Vec<&'a Track>> = HashMap::new();
        let mut artist_albums: HashMap<PersistentId, HashSet<PersistentId>> = HashMap::new();

        for track in &lib.tracks {
            if let Some(album_id) = track.album_persistent_id {
                album_tracks.entry(album_id).or_default().push(track);
            }
            if let Some(artist_id) = track.artist_persistent_id {
                artist_tracks.entry(artist_id).or_default().push(track);
                if let Some(album_id) = track.album_persistent_id {
                    artist_albums.entry(artist_id).or_default().insert(album_id);
                }
            }
        }
        for tracks in album_tracks.values_mut() {
            tracks.sort_by_key(|t| (t.disc_number, t.track_number));
        }
        let artist_album_counts = artist_albums
            .into_iter()
            .map(|(k, v)| (k, v.len()))
            .collect();

        let mut album_playlist_only = HashMap::new();
        for hsma in &raw.sections {
            if let HsmaChild::AlbumList(lama) = &hsma.child {
                for album in &lama.albums {
                    album_playlist_only.insert(
                        PersistentId(album.header.album_persistent_id),
                        album.header.playlist_only != 0,
                    );
                }
            }
        }

        Self {
            lib,
            album_tracks,
            artist_tracks,
            artist_album_counts,
            album_playlist_only,
            tracks_limit,
            cache: HashMap::new(),
        }
    }

    fn track_summary(t: &Track) -> TrackRefSummary {
        TrackRefSummary {
            persistent_id: t.persistent_id.to_string(),
            disc_number: t.disc_number,
            track_number: t.track_number,
            title: t.title.clone(),
            artist: t.artist.clone(),
            playlist_only: t.playlist_only,
            cloud_status: t.cloud_status.to_string(),
        }
    }

    fn cap_tracks(&self, tracks: &[&Track]) -> (Vec<TrackRefSummary>, usize) {
        let total = tracks.len();
        let limit = self.tracks_limit.unwrap_or(total);
        let sample = tracks
            .iter()
            .take(limit)
            .map(|t| Self::track_summary(t))
            .collect();
        let truncated = total.saturating_sub(limit);
        (sample, truncated)
    }

    fn resolve(&mut self, entity: UnknownEntity) -> EntityContext {
        if let Some(existing) = self.cache.get(&entity) {
            return existing.clone();
        }
        let ctx = match entity {
            UnknownEntity::Library => EntityContext::Library {
                persistent_id: self.lib.metadata.persistent_id.to_string(),
                app_version: self.lib.metadata.app_version.clone(),
                format_version: format!(
                    "{}.{}",
                    self.lib.metadata.format_major_version, self.lib.metadata.format_minor_version
                ),
                tracks: self.lib.tracks.len(),
                albums: self.lib.albums.len(),
                artists: self.lib.artists.len(),
                playlists: self.lib.playlists.len(),
            },
            UnknownEntity::Album(id) => self.resolve_album(id),
            UnknownEntity::Artist(id) => self.resolve_artist(id),
            UnknownEntity::Track(id) => self.resolve_track(id),
            UnknownEntity::Playlist(id) => self.resolve_playlist(id),
            UnknownEntity::PlaylistTrack {
                playlist_id,
                track_id,
                item_index,
            } => self.resolve_playlist_track(playlist_id, track_id, item_index),
            UnknownEntity::SocialProfile(id) => self.resolve_social_profile(id),
            other => unreachable!("unhandled UnknownEntity variant in resolve: {other:?}"),
        };
        self.cache.insert(entity, ctx.clone());
        ctx
    }

    fn resolve_album(&self, id: PersistentId) -> EntityContext {
        let album: Option<&Album> = self.lib.album_by_id(id);
        let tracks = self.album_tracks.get(&id).map_or(&[][..], Vec::as_slice);
        let (sample_tracks, tracks_truncated) = self.cap_tracks(tracks);
        EntityContext::Album {
            persistent_id: id.to_string(),
            title: album.and_then(|a| a.title.clone()),
            artist: album.and_then(|a| a.artist.clone()),
            album_artist: album.and_then(|a| a.album_artist.clone()),
            is_compilation: album.is_some_and(|a| a.is_compilation),
            playlist_only: self.album_playlist_only.get(&id).copied().unwrap_or(false),
            star_rating: album.map_or(0, |a| a.star_rating),
            first_track_persistent_id: album
                .and_then(|a| a.first_track_persistent_id)
                .map(|p| p.to_string()),
            apple_music_store_album_id: album.and_then(|a| a.apple_music_store_album_id),
            track_count: tracks.len(),
            sample_tracks,
            tracks_truncated,
        }
    }

    fn resolve_artist(&self, id: PersistentId) -> EntityContext {
        let artist: Option<&Artist> = self.lib.artist_by_id(id);
        let tracks = self.artist_tracks.get(&id).map_or(&[][..], Vec::as_slice);
        let (sample_tracks, tracks_truncated) = self.cap_tracks(tracks);
        EntityContext::Artist {
            persistent_id: id.to_string(),
            name: artist.and_then(|a| a.name.clone()),
            sort_name: artist.and_then(|a| a.sort_name.clone()),
            apple_music_store_artist_id: artist.and_then(|a| a.apple_music_store_artist_id),
            album_count: self.artist_album_counts.get(&id).copied().unwrap_or(0),
            track_count: tracks.len(),
            sample_tracks,
            tracks_truncated,
        }
    }

    fn resolve_track(&self, id: PersistentId) -> EntityContext {
        let track: Option<&Track> = self.lib.track_by_id(id);
        EntityContext::Track {
            persistent_id: id.to_string(),
            title: track.and_then(|t| t.title.clone()),
            artist: track.and_then(|t| t.artist.clone()),
            album: track.and_then(|t| t.album.clone()),
            album_artist: track.and_then(|t| t.album_artist.clone()),
            genre: track.and_then(|t| t.genre.clone()),
            year: track.map_or(0, |t| t.year),
            track_number: track.map_or(0, |t| t.track_number),
            disc_number: track.map_or(0, |t| t.disc_number),
            duration_ms: track.and_then(|t| t.duration_ms),
            media_type: track.map_or_else(String::new, |t| t.media_type.to_string()),
            cloud_status: track.map_or_else(String::new, |t| t.cloud_status.to_string()),
            downloaded_state: track.map_or_else(String::new, |t| t.downloaded_state.to_string()),
            playlist_only: track.is_some_and(|t| t.playlist_only),
            stars: track.map_or(0, Track::stars),
            play_count: track.and_then(|t| t.play_count),
            skip_count: track.and_then(|t| t.skip_count),
        }
    }

    fn resolve_playlist(&self, id: PersistentId) -> EntityContext {
        let pl: Option<&Playlist> = self.lib.playlist_by_id(id);
        let total = pl.map_or(0, |p| p.track_persistent_ids.len());
        let limit = self.tracks_limit.unwrap_or(total);
        let sample_tracks: Vec<TrackRefSummary> = pl.map_or_default(|p| {
            p.track_persistent_ids
                .iter()
                .filter_map(|&tid| self.lib.track_by_id(tid))
                .take(limit)
                .map(Self::track_summary)
                .collect()
        });
        let tracks_truncated = total.saturating_sub(sample_tracks.len());
        EntityContext::Playlist {
            persistent_id: id.to_string(),
            name: pl.and_then(|p| p.name.clone()),
            kind: pl.map_or_else(String::new, |p| p.kind.to_string()),
            share_mode: pl.map_or_else(String::new, |p| p.share_mode.to_string()),
            is_master: pl.is_some_and(|p| p.is_master),
            is_folder: pl.is_some_and(|p| p.is_folder),
            is_smart: pl.is_some_and(|p| p.is_smart),
            track_count: total,
            sample_tracks,
            tracks_truncated,
        }
    }

    fn resolve_playlist_track(
        &self,
        playlist_id: PersistentId,
        track_id: PersistentId,
        item_index: usize,
    ) -> EntityContext {
        let pl = self.lib.playlist_by_id(playlist_id);
        let tr = self.lib.track_by_id(track_id);
        EntityContext::PlaylistTrack {
            playlist_id: playlist_id.to_string(),
            playlist_name: pl.and_then(|p| p.name.clone()),
            item_index,
            track_id: track_id.to_string(),
            track_title: tr.and_then(|t| t.title.clone()),
            track_artist: tr.and_then(|t| t.artist.clone()),
            track_album: tr.and_then(|t| t.album.clone()),
        }
    }

    fn resolve_social_profile(&self, id: PersistentId) -> EntityContext {
        let sp: Option<&SocialProfile> = self.lib.social_profile_by_id(id);
        EntityContext::SocialProfile {
            persistent_id: id.to_string(),
            profile_id: sp.and_then(|s| s.profile_id.clone()),
            name: sp.and_then(|s| s.name.clone()),
            handle: sp.and_then(|s| s.handle.clone()),
        }
    }
}

#[derive(Debug, Clone)]
struct RawHit {
    section: UnknownSection,
    field_name: String,
    span_start: usize,
    offset_info: String,
    entity: UnknownEntity,
    subcontext: Option<String>,
    value: String,
    is_zero: bool,
}

#[derive(Debug, Clone, Copy)]
enum SpanKindStats {
    Fixed {
        end: usize,
    },
    Tail {
        min_len: Option<usize>,
        max_len: Option<usize>,
    },
    Payload {
        min_len: usize,
        max_len: usize,
    },
}

impl SpanKindStats {
    fn from_span(span: UnknownSpan) -> Self {
        match span {
            UnknownSpan::Fixed { end, .. } => Self::Fixed { end },
            UnknownSpan::Tail { len, .. } => {
                if len == 0 {
                    Self::Tail {
                        min_len: None,
                        max_len: None,
                    }
                } else {
                    Self::Tail {
                        min_len: Some(len),
                        max_len: Some(len),
                    }
                }
            }
            other => unreachable!("unhandled UnknownSpan variant in from_span: {other:?}"),
        }
    }

    fn record_len(&mut self, len: usize) {
        match self {
            Self::Tail { min_len, max_len } if len > 0 => {
                *min_len = Some(min_len.map_or(len, |m| m.min(len)));
                *max_len = Some(max_len.map_or(len, |m| m.max(len)));
            }
            Self::Payload { min_len, max_len } => {
                *min_len = (*min_len).min(len);
                *max_len = (*max_len).max(len);
            }
            Self::Fixed { .. } | Self::Tail { .. } => {}
        }
    }

    fn label(self, start: usize) -> String {
        match self {
            Self::Fixed { end } => format!("{start}..{end}"),
            Self::Tail {
                min_len: Some(min),
                max_len: Some(max),
            } if min == max => format!("{start}..end ({min} bytes)"),
            Self::Tail {
                min_len: Some(min),
                max_len: Some(max),
            } => format!("{start}..end ({min}..={max} bytes)"),
            Self::Tail { .. } => format!("{start}..end (0 bytes)"),
            Self::Payload { min_len, max_len } if min_len == max_len => format!("0..{min_len}"),
            Self::Payload { min_len, max_len } => format!("{min_len}..={max_len} bytes"),
        }
    }
}

struct FieldStats {
    section: UnknownSection,
    field_name: String,
    span_start: usize,
    span_kind: SpanKindStats,
    total_instances: usize,
    empty_instances: usize,
    nonzero_instances: usize,
    distinct_nonzero: HashSet<String>,
}

impl FieldStats {
    fn span_label(&self) -> String {
        self.span_kind.label(self.span_start)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CollectMode {
    Query,
    ListFields,
    ProbeSelector,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ZeroMode {
    IncludeAll,
    ExcludeZero,
    OnlyZeros,
}

impl ZeroMode {
    fn matches(self, is_zero: bool) -> bool {
        match self {
            Self::IncludeAll => true,
            Self::ExcludeZero => !is_zero,
            Self::OnlyZeros => is_zero,
        }
    }
}

type StatsMap = BTreeMap<UnknownSection, BTreeMap<String, FieldStats>>;

struct Collector<'a> {
    selector: Option<&'a FieldSelector>,
    entity_filter: Option<&'a EntityFilter>,
    value_filter: Option<&'a str>,
    zero_mode: ZeroMode,
    mode: CollectMode,
    stats: StatsMap,
    hits: Vec<RawHit>,
}

impl<'a> Collector<'a> {
    fn new(
        selector: Option<&'a FieldSelector>,
        entity_filter: Option<&'a EntityFilter>,
        value_filter: Option<&'a str>,
        zero_mode: ZeroMode,
        mode: CollectMode,
    ) -> Self {
        Self {
            selector,
            entity_filter,
            value_filter,
            zero_mode,
            mode,
            stats: BTreeMap::new(),
            hits: Vec::new(),
        }
    }

    fn entity_allowed(&self, entity: UnknownEntity) -> bool {
        self.entity_filter
            .is_none_or(|ef| ef.matches_entity(entity))
    }

    fn get_or_insert_stat<'s>(
        stats: &'s mut StatsMap,
        section: UnknownSection,
        field_name: &str,
        span_start: usize,
        initial_kind: SpanKindStats,
    ) -> &'s mut FieldStats {
        stats
            .entry(section)
            .or_default()
            .entry(field_name.to_string())
            .or_insert_with(|| FieldStats {
                section,
                field_name: field_name.to_string(),
                span_start,
                span_kind: initial_kind,
                total_instances: 0,
                empty_instances: 0,
                nonzero_instances: 0,
                distinct_nonzero: HashSet::new(),
            })
    }

    fn record_payload_hit(
        &mut self,
        section: UnknownSection,
        field_name: String,
        entity: UnknownEntity,
        subcontext: Option<String>,
        raw_bytes: &[u8],
    ) {
        let len = raw_bytes.len();
        let is_zero = raw_bytes.iter().all(|&b| b == 0);
        let stat = Self::get_or_insert_stat(
            &mut self.stats,
            section,
            &field_name,
            0,
            SpanKindStats::Payload {
                min_len: len,
                max_len: len,
            },
        );
        stat.span_kind.record_len(len);
        stat.total_instances += 1;
        if !is_zero {
            stat.nonzero_instances += 1;
        }

        match self.mode {
            CollectMode::ProbeSelector => return,
            CollectMode::ListFields => {
                if !is_zero {
                    stat.distinct_nonzero.insert(hex::encode(raw_bytes));
                }
                return;
            }
            CollectMode::Query => {}
        }

        if !self.zero_mode.matches(is_zero) {
            return;
        }
        let val_str = hex::encode(raw_bytes);
        if let Some(vf) = self.value_filter
            && !matches_value_filter(&val_str, vf)
        {
            return;
        }

        self.hits.push(RawHit {
            section,
            field_name,
            span_start: 0,
            offset_info: format!("0..{len}"),
            entity,
            subcontext,
            value: val_str,
            is_zero,
        });
    }
}

impl UnknownVisitor for Collector<'_> {
    fn visit_unknown<T: UnknownValue>(
        &mut self,
        ctx: UnknownContext,
        field_name: &str,
        span: UnknownSpan,
        value: &Unknown<T>,
    ) {
        if !self.entity_allowed(ctx.entity) {
            return;
        }
        if let Some(sel) = self.selector
            && !sel.matches_unknown_field(ctx.section, field_name)
        {
            return;
        }

        let stat = Self::get_or_insert_stat(
            &mut self.stats,
            ctx.section,
            field_name,
            span.start(),
            SpanKindStats::from_span(span),
        );
        if span.is_empty() {
            stat.empty_instances += 1;
            return;
        }

        let is_zero = value.is_zero();
        stat.span_kind.record_len(span.len());
        stat.total_instances += 1;
        if !is_zero {
            stat.nonzero_instances += 1;
        }

        match self.mode {
            CollectMode::ProbeSelector => return,
            CollectMode::ListFields => {
                if !is_zero {
                    stat.distinct_nonzero.insert(value.format_unknown());
                }
                return;
            }
            CollectMode::Query => {}
        }

        if !self.zero_mode.matches(is_zero) {
            return;
        }
        let val_str = value.format_unknown();
        if let Some(vf) = self.value_filter
            && !matches_value_filter(&val_str, vf)
        {
            return;
        }

        self.hits.push(RawHit {
            section: ctx.section,
            field_name: field_name.to_string(),
            span_start: span.start(),
            offset_info: span.to_string(),
            entity: ctx.entity,
            subcontext: ctx.subcontext.map(|s| s.to_string()),
            value: val_str,
            is_zero,
        });
    }

    fn visit_unhandled_boma(&mut self, ctx: UnknownContext, subtype: u32, raw_bytes: &[u8]) {
        if !self.entity_allowed(ctx.entity) {
            return;
        }
        if let Some(sel) = self.selector
            && !sel.matches_unhandled_boma(ctx.section, subtype)
        {
            return;
        }
        self.record_payload_hit(
            ctx.section,
            format!("0x{subtype:04X}"),
            ctx.entity,
            ctx.subcontext.map(|s| s.to_string()),
            raw_bytes,
        );
    }

    fn visit_unknown_hsma(
        &mut self,
        ctx: UnknownContext,
        section_kind: u32,
        kind: SectionKind,
        signature: [u8; 4],
        raw_bytes: &[u8],
    ) {
        if !self.entity_allowed(ctx.entity) {
            return;
        }
        let field_name = format!("unknown_child_{section_kind}");
        if let Some(sel) = self.selector
            && !sel.matches_unknown_field(UnknownSection::Hsma, &field_name)
        {
            return;
        }
        let subcontext = ctx.subcontext.map_or_else(
            || format!("hsma kind={kind} sig={}", hex::encode(signature)),
            |s| format!("{s} sig={}", hex::encode(signature)),
        );
        self.record_payload_hit(
            UnknownSection::Hsma,
            field_name,
            ctx.entity,
            Some(subcontext),
            raw_bytes,
        );
    }
}

fn stats_matching_keys<'a>(
    stats: &'a StatsMap,
    selector: &'a FieldSelector,
) -> Vec<(UnknownSection, &'a str)> {
    match selector {
        FieldSelector::BareField { field } | FieldSelector::AnySectionField { field } => stats
            .iter()
            .filter_map(|(&s, fields)| {
                fields
                    .contains_key(field.as_str())
                    .then_some((s, field.as_str()))
            })
            .collect(),
        FieldSelector::SectionField { sections, field } => sections
            .iter()
            .filter_map(|&s| {
                stats
                    .get(&s)
                    .filter(|fields| fields.contains_key(field.as_str()))
                    .map(|_| (s, field.as_str()))
            })
            .collect(),
        FieldSelector::BomaPayload {
            boma_sections,
            subtype: BomaSubtypeFilter::Exact(sub),
        } => {
            let key = format!("0x{sub:04X}");
            stats
                .iter()
                .filter(|(s, _)| boma_sections.as_ref().is_none_or(|bs| bs.contains(s)))
                .filter_map(|(&s, fields)| fields.get_key_value(&key).map(|(k, _)| (s, k.as_str())))
                .collect()
        }
        FieldSelector::AllFields
        | FieldSelector::SectionAll { .. }
        | FieldSelector::BomaPayload {
            subtype: BomaSubtypeFilter::All,
            ..
        } => Vec::new(),
    }
}

fn check_selector_keys(selector: &FieldSelector, stats: &StatsMap) -> Result<()> {
    match selector {
        FieldSelector::BareField { field } => {
            let matching_sections: Vec<String> = stats_matching_keys(stats, selector)
                .into_iter()
                .map(|(s, f)| format!("{s}.{f}"))
                .collect();
            if matching_sections.is_empty() {
                bail!(
                    "no unknown field `{field}` found in this library; run with `--list-fields` to see available selectors"
                );
            }
            if matching_sections.len() > 1 {
                let first = matching_sections.first().map_or("", String::as_str);
                bail!(
                    "ambiguous field `{field}` matches multiple sections: {}; specify one (e.g. `-f {first}`) or use `-f '*.{field}'`",
                    matching_sections.join(", ")
                );
            }
        }
        FieldSelector::SectionField { sections, field } => {
            if stats_matching_keys(stats, selector).is_empty() {
                let names: Vec<&str> = sections.iter().map(|s| s.as_str()).collect();
                bail!(
                    "unknown field `{field}` not found in section(s) {}; run with `--list-fields` to see available selectors",
                    names.join(", ")
                );
            }
        }
        FieldSelector::AnySectionField { field } => {
            if stats_matching_keys(stats, selector).is_empty() {
                bail!(
                    "no unknown field `{field}` found in any section; run with `--list-fields` to see available selectors"
                );
            }
        }
        FieldSelector::BomaPayload {
            subtype: BomaSubtypeFilter::Exact(sub),
            ..
        } => {
            let known = BomaSubtype::from(*sub);
            if known.payload_kind() != BomaPayloadKind::RawUnknown
                && stats_matching_keys(stats, selector).is_empty()
            {
                bail!(
                    "boma subtype 0x{sub:04X} ({}) is already decoded as `{}` (not an unhandled raw boma payload); query its struct fields or run `--list-fields`",
                    known.name(),
                    known.payload_kind(),
                );
            }
        }
        FieldSelector::AllFields
        | FieldSelector::SectionAll { .. }
        | FieldSelector::BomaPayload {
            subtype: BomaSubtypeFilter::All,
            ..
        } => {}
    }
    Ok(())
}

fn validate_selector_matches(
    raw: &RawLibraryFile,
    selector: &FieldSelector,
    stats: &StatsMap,
    has_entity_filter: bool,
) -> Result<()> {
    if !has_entity_filter || !stats_matching_keys(stats, selector).is_empty() {
        return check_selector_keys(selector, stats);
    }
    // An active `--entity` filter may skip every item of the target section before
    // `stats` records the field. Probe `raw` without the entity filter so valid
    // combinations return empty matches while genuine field typos still error.
    let mut probe = Collector::new(
        Some(selector),
        None,
        None,
        ZeroMode::IncludeAll,
        CollectMode::ProbeSelector,
    );
    raw.visit_unknowns(
        UnknownContext::for_section(UnknownSection::File),
        &mut probe,
    );
    check_selector_keys(selector, &probe.stats)
}

fn count_empty_tail_instances(stats: &StatsMap) -> usize {
    stats
        .values()
        .flat_map(BTreeMap::values)
        .filter(|s| s.total_instances == 0)
        .map(|s| s.empty_instances)
        .sum()
}

fn build_grouped_by_value(
    hits: Vec<RawHit>,
    stats: &StatsMap,
    ctx_builder: &mut LibraryContextBuilder<'_>,
    examples_limit: Option<usize>,
) -> Vec<FieldQueryGroup> {
    let mut by_field: BTreeMap<(UnknownSection, String), Vec<RawHit>> = BTreeMap::new();
    for hit in hits {
        by_field
            .entry((hit.section, hit.field_name.clone()))
            .or_default()
            .push(hit);
    }

    let mut groups = Vec::new();
    for ((section, field_name), field_hits) in by_field {
        let stat = stats
            .get(&section)
            .and_then(|sec_map| sec_map.get(field_name.as_str()));
        let offset_info = stat
            .map(FieldStats::span_label)
            .or_else(|| field_hits.first().map(|h| h.offset_info.clone()))
            .unwrap_or_default();
        let total_instances = stat.map_or(field_hits.len(), |s| s.total_instances);
        let nonzero_instances = stat.map_or(0, |s| s.nonzero_instances);
        let matched_instances = field_hits.len();

        let mut buckets_map: HashMap<(String, bool), Vec<RawHit>> = HashMap::new();
        for hit in field_hits {
            buckets_map
                .entry((hit.value.clone(), hit.is_zero))
                .or_default()
                .push(hit);
        }

        let distinct_values = buckets_map.len();
        let mut bucket_entries: Vec<((String, bool), Vec<RawHit>)> =
            buckets_map.into_iter().collect();
        bucket_entries.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then_with(|| a.0.0.cmp(&b.0.0)));

        let buckets = bucket_entries
            .into_iter()
            .map(|((value, is_zero), items)| {
                let count = items.len();
                let take_n = examples_limit.unwrap_or(count);
                let examples: Vec<ContextualOccurrence> = items
                    .into_iter()
                    .take(take_n)
                    .map(|h| ContextualOccurrence {
                        subcontext: h.subcontext,
                        entity: ctx_builder.resolve(h.entity),
                    })
                    .collect();
                let shown = examples.len();
                ValueBucket {
                    value,
                    is_zero,
                    count,
                    shown,
                    examples,
                }
            })
            .collect();

        groups.push(FieldQueryGroup {
            struct_aliases: struct_aliases_for_section(section),
            section: section.as_str().to_string(),
            field_name,
            offset_info,
            total_instances,
            nonzero_instances,
            matched_instances,
            distinct_values,
            buckets,
        });
    }
    groups
}

fn build_grouped_by_entity(
    hits: Vec<RawHit>,
    ctx_builder: &mut LibraryContextBuilder<'_>,
) -> Vec<EntityQueryResult> {
    let mut by_entity: BTreeMap<UnknownEntity, Vec<RawHit>> = BTreeMap::new();
    for hit in hits {
        by_entity.entry(hit.entity).or_default().push(hit);
    }

    by_entity
        .into_iter()
        .map(|(entity, mut entity_hits)| {
            entity_hits.sort_by(|a, b| {
                a.section
                    .as_str()
                    .cmp(b.section.as_str())
                    .then_with(|| a.span_start.cmp(&b.span_start))
                    .then_with(|| a.field_name.cmp(&b.field_name))
                    .then_with(|| a.subcontext.cmp(&b.subcontext))
            });
            let fields = entity_hits
                .into_iter()
                .map(|h| EntityFieldHit {
                    section: h.section.as_str().to_string(),
                    field_name: h.field_name,
                    offset_info: h.offset_info,
                    subcontext: h.subcontext,
                    value: h.value,
                    is_zero: h.is_zero,
                })
                .collect();
            EntityQueryResult {
                entity: ctx_builder.resolve(entity),
                fields,
            }
        })
        .collect()
}

fn build_field_list(stats: StatsMap, filter: FieldListFilter) -> QueryResults {
    let mut stats_vec: Vec<FieldStats> = stats
        .into_values()
        .flat_map(BTreeMap::into_values)
        .filter(|s| s.total_instances > 0)
        .filter(|s| match filter {
            FieldListFilter::All => true,
            FieldListFilter::NonZero => s.nonzero_instances > 0,
            FieldListFilter::OnlyZeros => s.nonzero_instances == 0,
        })
        .collect();
    stats_vec.sort_by(|a, b| {
        a.section
            .as_str()
            .cmp(b.section.as_str())
            .then_with(|| a.span_start.cmp(&b.span_start))
            .then_with(|| a.field_name.cmp(&b.field_name))
    });
    let fields = stats_vec
        .into_iter()
        .map(|s| FieldListing {
            struct_aliases: struct_aliases_for_section(s.section),
            span: s.span_label(),
            section: s.section.as_str().to_string(),
            field_name: s.field_name,
            total_instances: s.total_instances,
            nonzero_instances: s.nonzero_instances,
            distinct_nonzero_count: s.distinct_nonzero.len(),
        })
        .collect();
    QueryResults::FieldList { fields }
}

fn build_flat_results(
    hits: Vec<RawHit>,
    ctx_builder: &mut LibraryContextBuilder<'_>,
    examples: Option<Limit>,
) -> QueryResults {
    let total_matches = hits.len();
    let limit = match examples {
        Some(Limit::Unlimited) => total_matches,
        Some(Limit::Capped(n)) => n,
        None => 50,
    };
    let matches: Vec<FlatOccurrence> = hits
        .into_iter()
        .take(limit)
        .map(|h| FlatOccurrence {
            section: h.section.as_str().to_string(),
            field_name: h.field_name,
            offset_info: h.offset_info,
            subcontext: h.subcontext,
            value: h.value,
            is_zero: h.is_zero,
            entity: ctx_builder.resolve(h.entity),
        })
        .collect();
    let shown = matches.len();
    let truncated = total_matches.saturating_sub(shown);
    QueryResults::Flat {
        total_matches,
        shown,
        truncated,
        matches,
    }
}

fn resolve_query_zero_mode<'a>(
    value_filter: Option<&'a ValuePredicate>,
    selector: Option<&FieldSelector>,
) -> (ZeroMode, Option<&'a str>, String) {
    match value_filter {
        Some(ValuePredicate::Exact(val)) => (
            ZeroMode::IncludeAll,
            Some(val.as_str()),
            "include zeros (--value)".to_string(),
        ),
        Some(ValuePredicate::NonZero) => (
            ZeroMode::ExcludeZero,
            None,
            "exclude zeros (--nonzero)".to_string(),
        ),
        Some(ValuePredicate::IncludeZero) => (
            ZeroMode::IncludeAll,
            None,
            "include zeros (--include-zero)".to_string(),
        ),
        Some(ValuePredicate::OnlyZeros) => (
            ZeroMode::OnlyZeros,
            None,
            "only zero occurrences (--only-zeros)".to_string(),
        ),
        None => {
            if selector.is_some_and(FieldSelector::is_single_concrete_field) {
                (
                    ZeroMode::IncludeAll,
                    None,
                    "include zeros (single-field default)".to_string(),
                )
            } else {
                (
                    ZeroMode::ExcludeZero,
                    None,
                    "exclude zeros (multi-field/entity default)".to_string(),
                )
            }
        }
    }
}

fn run_list_fields(
    raw: &RawLibraryFile,
    field: Option<&str>,
    entity: Option<&str>,
    zero_filter: FieldListFilter,
) -> Result<QueryUnknownsReport> {
    let selector = field.map(parse_field_selector).transpose()?;
    let entity_filter = entity
        .map(|q| {
            let lib = Library::from(raw);
            EntityFilter::from_query(q, &lib)
        })
        .transpose()?;

    let mut collector = Collector::new(
        selector.as_ref(),
        entity_filter.as_ref(),
        None,
        ZeroMode::IncludeAll,
        CollectMode::ListFields,
    );
    raw.visit_unknowns(
        UnknownContext::for_section(UnknownSection::File),
        &mut collector,
    );

    if let Some(sel) = &selector {
        validate_selector_matches(raw, sel, &collector.stats, entity_filter.is_some())?;
    }

    let zero_filter_mode = match zero_filter {
        FieldListFilter::All => "all observed fields (--list-fields)".to_string(),
        FieldListFilter::NonZero => "exclude all-zero fields (--nonzero)".to_string(),
        FieldListFilter::OnlyZeros => "only all-zero fields (--only-zeros)".to_string(),
    };

    Ok(QueryUnknownsReport {
        zero_filter_mode,
        field_filter: field.map(str::to_string),
        entity_filter: entity.map(str::to_string),
        value_filter: None,
        results: build_field_list(collector.stats, zero_filter),
    })
}

fn run_occurrence_query(
    raw: &RawLibraryFile,
    field: Option<&str>,
    entity: Option<&str>,
    value_filter: Option<&ValuePredicate>,
    layout: OutputLayout,
    examples: Option<Limit>,
    tracks: Limit,
) -> Result<QueryUnknownsReport> {
    if field.is_none() && entity.is_none() {
        bail!("at least one of --field, --entity, or --list-fields is required");
    }

    let selector = field.map(parse_field_selector).transpose()?;
    let (zero_mode, exact_value, zero_filter_mode) =
        resolve_query_zero_mode(value_filter, selector.as_ref());

    let lib = Library::from(raw);
    let entity_filter = entity
        .map(|q| EntityFilter::from_query(q, &lib))
        .transpose()?;

    let mut collector = Collector::new(
        selector.as_ref(),
        entity_filter.as_ref(),
        exact_value,
        zero_mode,
        CollectMode::Query,
    );
    raw.visit_unknowns(
        UnknownContext::for_section(UnknownSection::File),
        &mut collector,
    );

    if let Some(sel) = &selector {
        validate_selector_matches(raw, sel, &collector.stats, entity_filter.is_some())?;
    }

    let tracks_limit = match tracks {
        Limit::Capped(n) => Some(n),
        Limit::Unlimited => None,
    };
    let mut ctx_builder = LibraryContextBuilder::new(raw, &lib, tracks_limit);

    let results = match layout {
        OutputLayout::Flat => build_flat_results(collector.hits, &mut ctx_builder, examples),
        OutputLayout::Grouped if selector.is_some() => {
            let examples_limit = match examples {
                Some(Limit::Unlimited) => None,
                Some(Limit::Capped(n)) => Some(n),
                None => Some(5),
            };
            let empty_tail_instances = count_empty_tail_instances(&collector.stats);
            let fields = build_grouped_by_value(
                collector.hits,
                &collector.stats,
                &mut ctx_builder,
                examples_limit,
            );
            QueryResults::GroupedByValue {
                fields,
                empty_tail_instances,
            }
        }
        OutputLayout::Grouped => {
            let entities = build_grouped_by_entity(collector.hits, &mut ctx_builder);
            QueryResults::GroupedByEntity { entities }
        }
    };

    Ok(QueryUnknownsReport {
        zero_filter_mode,
        field_filter: field.map(str::to_string),
        entity_filter: entity.map(str::to_string),
        value_filter: exact_value.map(str::to_string),
        results,
    })
}

pub(crate) fn query_unknowns(
    raw: &RawLibraryFile,
    command: &QueryCommand,
) -> Result<QueryUnknownsReport> {
    match command {
        QueryCommand::ListFields {
            field,
            entity,
            zero_filter,
        } => run_list_fields(raw, field.as_deref(), entity.as_deref(), *zero_filter),
        QueryCommand::Query {
            field,
            entity,
            value_filter,
            layout,
            examples,
            tracks,
        } => run_occurrence_query(
            raw,
            field.as_deref(),
            entity.as_deref(),
            value_filter.as_ref(),
            *layout,
            *examples,
            *tracks,
        ),
    }
}

impl fmt::Display for EntityContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Library {
                persistent_id,
                app_version,
                format_version,
                tracks,
                albums,
                artists,
                playlists,
            } => write!(
                f,
                "Library [{persistent_id}] app={app_version} fmt={format_version} ({tracks} tracks, {albums} albums, {artists} artists, {playlists} playlists)"
            ),
            Self::Album { .. } => self.fmt_album(f),
            Self::Track { .. } => self.fmt_track(f),
            Self::Artist { .. } => self.fmt_artist(f),
            Self::Playlist { .. } | Self::PlaylistTrack { .. } | Self::SocialProfile { .. } => {
                self.fmt_secondary(f)
            }
        }
    }
}

impl EntityContext {
    fn fmt_album(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self::Album {
            persistent_id,
            title,
            artist,
            album_artist,
            is_compilation,
            playlist_only,
            star_rating,
            apple_music_store_album_id,
            track_count,
            ..
        } = self
        else {
            return Ok(());
        };
        let display_artist = artist
            .as_deref()
            .or(album_artist.as_deref())
            .unwrap_or("<unknown artist>");
        let aa_note = match (artist.as_deref(), album_artist.as_deref()) {
            (Some(a), Some(aa)) if a != aa => format!(", album_artist={aa:?}"),
            _ => String::new(),
        };
        let rating_note = if *star_rating > 0 {
            format!(", rating={star_rating}")
        } else {
            String::new()
        };
        let store_note =
            apple_music_store_album_id.map_or(String::new(), |id| format!(", store_id={id}"));
        write!(
            f,
            "Album [{persistent_id}] \"{}\" — {display_artist} ({track_count} tracks, compilation={is_compilation}, playlist_only={playlist_only}{rating_note}{store_note}{aa_note})",
            title.as_deref().unwrap_or("<untitled>"),
        )
    }

    fn fmt_track(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self::Track {
            persistent_id,
            title,
            artist,
            album,
            genre,
            year,
            track_number,
            disc_number,
            media_type,
            cloud_status,
            downloaded_state,
            playlist_only,
            stars,
            play_count,
            skip_count,
            ..
        } = self
        else {
            return Ok(());
        };
        let year_note = if *year > 0 {
            format!(", {year}")
        } else {
            String::new()
        };
        let genre_note = genre
            .as_deref()
            .filter(|g| !g.is_empty())
            .map_or(String::new(), |g| format!(", genre={g:?}"));
        let plays = play_count.map_or_else(|| "-".to_string(), |n| n.to_string());
        let skips = skip_count.map_or_else(|| "-".to_string(), |n| n.to_string());
        write!(
            f,
            "Track [{persistent_id}] \"{}\" — {} (album: {}, D{disc_number}T{track_number}{year_note}{genre_note}) [media={media_type}, cloud={cloud_status}, local={downloaded_state}, playlist_only={playlist_only}, stars={stars}, plays={plays}, skips={skips}]",
            title.as_deref().unwrap_or("<untitled>"),
            artist.as_deref().unwrap_or("<unknown artist>"),
            album.as_deref().unwrap_or("<unknown album>"),
        )
    }

    fn fmt_artist(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self::Artist {
            persistent_id,
            name,
            sort_name,
            apple_music_store_artist_id,
            album_count,
            track_count,
            ..
        } = self
        else {
            return Ok(());
        };
        let sort_note = match (name.as_deref(), sort_name.as_deref()) {
            (n, Some(s)) if n != Some(s) && !s.is_empty() => format!(" [sort: {s:?}]"),
            _ => String::new(),
        };
        let store_note = if let Some(id) = apple_music_store_artist_id {
            format!(", store_id={id}")
        } else {
            String::new()
        };
        write!(
            f,
            "Artist [{persistent_id}] \"{}\"{sort_note} ({album_count} albums, {track_count} tracks{store_note})",
            name.as_deref().unwrap_or("<unnamed>"),
        )
    }

    fn fmt_secondary(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Playlist {
                persistent_id,
                name,
                kind,
                share_mode,
                is_master,
                is_folder,
                is_smart,
                track_count,
                ..
            } => write!(
                f,
                "Playlist [{persistent_id}] \"{}\" ({kind}, {track_count} tracks, smart={is_smart}, folder={is_folder}, master={is_master}, share={share_mode})",
                name.as_deref().unwrap_or("<unnamed>"),
            ),
            Self::PlaylistTrack {
                playlist_id,
                playlist_name,
                item_index,
                track_id,
                track_title,
                track_artist,
                ..
            } => write!(
                f,
                "PlaylistTrack [{playlist_id} \"{}\" #{item_index}] -> [{track_id}] \"{}\" — {}",
                playlist_name.as_deref().unwrap_or("<unnamed>"),
                track_title.as_deref().unwrap_or("<untitled>"),
                track_artist.as_deref().unwrap_or("<unknown artist>"),
            ),
            Self::SocialProfile {
                persistent_id,
                profile_id,
                name,
                handle,
            } => write!(
                f,
                "SocialProfile [{persistent_id}] \"{}\" (@{}, id={})",
                name.as_deref().unwrap_or("<unnamed>"),
                handle.as_deref().unwrap_or("-"),
                profile_id.as_deref().unwrap_or("-"),
            ),
            _ => Ok(()),
        }
    }
}

fn fmt_sample_tracks(f: &mut fmt::Formatter<'_>, entity: &EntityContext) -> fmt::Result {
    let (sample_tracks, truncated) = match entity {
        EntityContext::Album {
            sample_tracks,
            tracks_truncated,
            ..
        }
        | EntityContext::Artist {
            sample_tracks,
            tracks_truncated,
            ..
        }
        | EntityContext::Playlist {
            sample_tracks,
            tracks_truncated,
            ..
        } => (sample_tracks.as_slice(), *tracks_truncated),
        _ => return Ok(()),
    };
    for t in sample_tracks {
        let pl_only = if t.playlist_only {
            ", playlist_only"
        } else {
            ""
        };
        writeln!(
            f,
            "      • [{}] D{}T{} \"{}\" — {} ({}{pl_only})",
            t.persistent_id,
            t.disc_number,
            t.track_number,
            t.title.as_deref().unwrap_or("<untitled>"),
            t.artist.as_deref().unwrap_or("<unknown>"),
            t.cloud_status
        )?;
    }
    if truncated > 0 {
        writeln!(f, "      • ... and {truncated} more track(s)")?;
    }
    Ok(())
}

fn fmt_field_list(f: &mut fmt::Formatter<'_>, fields: &[FieldListing]) -> fmt::Result {
    writeln!(f, "Observed unknown fields ({}):", fields.len())?;
    for field in fields {
        let aliases = if field.struct_aliases.is_empty() {
            String::new()
        } else {
            format!(" [{}]", field.struct_aliases.join(", "))
        };
        writeln!(
            f,
            "  {}.{} ({}){} — total: {}, non-zero: {}, distinct non-zero: {}",
            field.section,
            field.field_name,
            field.span,
            aliases,
            field.total_instances,
            field.nonzero_instances,
            field.distinct_nonzero_count
        )?;
    }
    Ok(())
}

fn fmt_grouped_by_value(
    f: &mut fmt::Formatter<'_>,
    fields: &[FieldQueryGroup],
    empty_tail_instances: usize,
) -> fmt::Result {
    if fields.is_empty() {
        if empty_tail_instances > 0 {
            return writeln!(
                f,
                "No matching occurrences found ({empty_tail_instances} empty 0-byte tail instance(s))."
            );
        }
        return writeln!(f, "No matching occurrences found.");
    }
    for group in fields {
        let aliases = if group.struct_aliases.is_empty() {
            String::new()
        } else {
            format!(" [{}]", group.struct_aliases.join(", "))
        };
        writeln!(
            f,
            "{}.{} (offset {}){} — {}/{} matched ({} non-zero, {} distinct):",
            group.section,
            group.field_name,
            group.offset_info,
            aliases,
            group.matched_instances,
            group.total_instances,
            group.nonzero_instances,
            group.distinct_values
        )?;
        for bucket in &group.buckets {
            let zero_tag = if bucket.is_zero { " [zero]" } else { "" };
            writeln!(
                f,
                "  Value: {}{} — {} occurrence(s) (showing {}):",
                bucket.value, zero_tag, bucket.count, bucket.shown
            )?;
            for ex in &bucket.examples {
                let sub = ex
                    .subcontext
                    .as_deref()
                    .map_or(String::new(), |s| format!(" [{s}]"));
                writeln!(f, "    - {}{sub}", ex.entity)?;
                fmt_sample_tracks(f, &ex.entity)?;
            }
        }
    }
    Ok(())
}

fn fmt_grouped_by_entity(
    f: &mut fmt::Formatter<'_>,
    entities: &[EntityQueryResult],
) -> fmt::Result {
    if entities.is_empty() {
        return writeln!(f, "No matching entities found.");
    }
    for res in entities {
        writeln!(f, "{}", res.entity)?;
        fmt_sample_tracks(f, &res.entity)?;
        for hit in &res.fields {
            let sub = hit
                .subcontext
                .as_deref()
                .map_or(String::new(), |s| format!(" [{s}]"));
            writeln!(
                f,
                "  {}.{} ({}){} = {}",
                hit.section, hit.field_name, hit.offset_info, sub, hit.value
            )?;
        }
    }
    Ok(())
}

fn fmt_flat(
    f: &mut fmt::Formatter<'_>,
    total_matches: usize,
    shown: usize,
    truncated: usize,
    matches: &[FlatOccurrence],
) -> fmt::Result {
    writeln!(f, "Matches: {shown} of {total_matches}:")?;
    for m in matches {
        let sub = m
            .subcontext
            .as_deref()
            .map_or(String::new(), |s| format!(" [{s}]"));
        writeln!(
            f,
            "  {}.{} ({}){} = {} | {}",
            m.section, m.field_name, m.offset_info, sub, m.value, m.entity
        )?;
    }
    if truncated > 0 {
        writeln!(
            f,
            "... {truncated} more match(es) omitted (use --examples <N> or --all to show more)."
        )?;
    }
    Ok(())
}

impl fmt::Display for QueryUnknownsReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "=== Unknowns Query ===")?;
        let hide_list_default = matches!(self.results, QueryResults::FieldList { .. })
            && self.zero_filter_mode == "all observed fields (--list-fields)";
        if !hide_list_default {
            writeln!(f, "Zero filter: {}", self.zero_filter_mode)?;
        }
        if let Some(field) = &self.field_filter {
            writeln!(f, "Field filter: {field}")?;
        }
        if let Some(entity) = &self.entity_filter {
            writeln!(f, "Entity filter: {entity}")?;
        }
        if let Some(val) = &self.value_filter {
            writeln!(f, "Value filter: {val}")?;
        }
        writeln!(f)?;

        match &self.results {
            QueryResults::FieldList { fields } => fmt_field_list(f, fields),
            QueryResults::GroupedByValue {
                fields,
                empty_tail_instances,
            } => fmt_grouped_by_value(f, fields, *empty_tail_instances),
            QueryResults::GroupedByEntity { entities } => fmt_grouped_by_entity(f, entities),
            QueryResults::Flat {
                total_matches,
                shown,
                truncated,
                matches,
            } => fmt_flat(f, *total_matches, *shown, *truncated, matches),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put_u16(buf: &mut [u8], off: usize, val: u16) {
        buf[off..off + 2].copy_from_slice(&val.to_le_bytes());
    }

    fn put_u32(buf: &mut [u8], off: usize, val: u32) {
        buf[off..off + 4].copy_from_slice(&val.to_le_bytes());
    }

    fn put_u64(buf: &mut [u8], off: usize, val: u64) {
        buf[off..off + 8].copy_from_slice(&val.to_le_bytes());
    }

    fn make_hfma(
        track_count: u32,
        playlist_count: u32,
        album_count: u32,
        artist_count: u32,
        lib_pid: u64,
        unk_60: u32,
    ) -> Vec<u8> {
        let mut buf = vec![0u8; 160];
        buf[0..4].copy_from_slice(b"hfma");
        put_u32(&mut buf, 4, 160);
        put_u16(&mut buf, 12, 23);
        put_u16(&mut buf, 14, 1);
        buf[16..25].copy_from_slice(b"1.7.0.156");
        put_u64(&mut buf, 48, lib_pid);
        put_u32(&mut buf, 56, 9);
        put_u32(&mut buf, 60, unk_60);
        put_u32(&mut buf, 68, track_count);
        put_u32(&mut buf, 72, playlist_count);
        put_u32(&mut buf, 76, album_count);
        put_u32(&mut buf, 80, artist_count);
        put_u32(&mut buf, 84, 102_400);
        buf
    }

    fn wrap_hsma(subtype: u32, child: &[u8]) -> Vec<u8> {
        let mut hdr = vec![0u8; 56];
        hdr[0..4].copy_from_slice(b"hsma");
        put_u32(&mut hdr, 4, 56);
        let total = 56u32 + u32::try_from(child.len()).unwrap();
        put_u32(&mut hdr, 8, total);
        put_u32(&mut hdr, 12, subtype);
        hdr.extend_from_slice(child);
        hdr
    }

    fn make_str_boma(subtype: u32, text: &str, unk_12: u32) -> Vec<u8> {
        let mut utf16 = Vec::new();
        for u in text.encode_utf16() {
            utf16.extend_from_slice(&u.to_le_bytes());
        }
        let total = 20u32 + 16 + u32::try_from(utf16.len()).unwrap();
        let mut buf = vec![0u8; 36];
        buf[0..4].copy_from_slice(b"boma");
        put_u32(&mut buf, 4, 20);
        put_u32(&mut buf, 8, total);
        put_u32(&mut buf, 12, subtype);
        put_u32(&mut buf, 20, 1); // UTF-16LE
        put_u32(&mut buf, 24, u32::try_from(utf16.len()).unwrap());
        put_u32(&mut buf, 32, unk_12);
        buf.extend_from_slice(&utf16);
        buf
    }

    fn make_raw_boma(subtype: u32, payload: &[u8]) -> Vec<u8> {
        let total = 20u32 + u32::try_from(payload.len()).unwrap();
        let mut buf = vec![0u8; 20];
        buf[0..4].copy_from_slice(b"boma");
        put_u32(&mut buf, 4, 20);
        put_u32(&mut buf, 8, total);
        put_u32(&mut buf, 12, subtype);
        buf.extend_from_slice(payload);
        buf
    }

    fn make_track_numerics_boma(subrecord_kind: u32, unk_300_val: i32) -> Vec<u8> {
        let mut payload = vec![0u8; 364];
        put_u32(&mut payload, 4, subrecord_kind);
        payload[300..304].copy_from_slice(&unk_300_val.to_le_bytes());
        make_raw_boma(0x0001, &payload)
    }

    fn make_album_item(
        pid: u64,
        unk_24: u8,
        unk_28: u32,
        title: &str,
        artist: &str,
        extra_bomas: &[Vec<u8>],
    ) -> Vec<u8> {
        let mut bomas = Vec::new();
        bomas.extend_from_slice(&make_str_boma(0x012C, title, 0));
        bomas.extend_from_slice(&make_str_boma(0x012D, artist, 0));
        for b in extra_bomas {
            bomas.extend_from_slice(b);
        }
        let boma_count = 2 + u32::try_from(extra_bomas.len()).unwrap();
        let mut hdr = vec![0u8; 140];
        hdr[0..4].copy_from_slice(b"iama");
        put_u32(&mut hdr, 4, 140);
        put_u32(&mut hdr, 8, 140 + u32::try_from(bomas.len()).unwrap());
        put_u32(&mut hdr, 12, boma_count);
        put_u64(&mut hdr, 16, pid);
        hdr[24] = unk_24;
        put_u32(&mut hdr, 28, unk_28);
        put_u64(&mut hdr, 64, pid);
        hdr.extend_from_slice(&bomas);
        hdr
    }

    fn make_artist_item(pid: u64, unk_24: u32, name: &str) -> Vec<u8> {
        let boma = make_str_boma(0x0190, name, 0);
        let mut hdr = vec![0u8; 140];
        hdr[0..4].copy_from_slice(b"iAma");
        put_u32(&mut hdr, 4, 140);
        put_u32(&mut hdr, 8, 140 + u32::try_from(boma.len()).unwrap());
        put_u32(&mut hdr, 12, 1);
        put_u64(&mut hdr, 16, pid);
        put_u32(&mut hdr, 24, unk_24);
        hdr.extend_from_slice(&boma);
        hdr
    }

    struct TrackSpec<'a> {
        pid: u64,
        album_pid: u64,
        artist_pid: u64,
        disc: u16,
        track_num: u16,
        title: &'a str,
        artist: &'a str,
        album: &'a str,
    }

    fn make_track_item(spec: &TrackSpec<'_>, extra_bomas: &[Vec<u8>]) -> Vec<u8> {
        let mut bomas = Vec::new();
        bomas.extend_from_slice(&make_str_boma(0x0002, spec.title, 0));
        bomas.extend_from_slice(&make_str_boma(0x0003, spec.album, 0));
        bomas.extend_from_slice(&make_str_boma(0x0004, spec.artist, 0));
        for b in extra_bomas {
            bomas.extend_from_slice(b);
        }
        let boma_count = 3 + u32::try_from(extra_bomas.len()).unwrap();
        let mut hdr = vec![0u8; 376];
        hdr[0..4].copy_from_slice(b"itma");
        put_u32(&mut hdr, 4, 376);
        put_u32(&mut hdr, 8, 376 + u32::try_from(bomas.len()).unwrap());
        put_u32(&mut hdr, 12, boma_count);
        put_u64(&mut hdr, 16, spec.pid);
        put_u16(&mut hdr, 84, spec.disc);
        put_u16(&mut hdr, 160, spec.track_num);
        put_u64(&mut hdr, 172, spec.album_pid);
        put_u64(&mut hdr, 180, spec.artist_pid);
        hdr.extend_from_slice(&bomas);
        hdr
    }

    fn make_ipfa_boma(track_pid: u64, unk_28_val: u32) -> Vec<u8> {
        let mut payload = vec![0u8; 68];
        payload[0..4].copy_from_slice(b"ipfa");
        put_u32(&mut payload, 4, 68);
        put_u64(&mut payload, 20, track_pid);
        put_u32(&mut payload, 28, unk_28_val);
        make_raw_boma(0x00CE, &payload)
    }

    fn make_compact_ipfa_boma(track_pid: u64, unk_24_val: u64) -> Vec<u8> {
        let mut payload = vec![0u8; 32];
        payload[0..4].copy_from_slice(b"IPfa");
        put_u32(&mut payload, 4, 32);
        put_u64(&mut payload, 16, track_pid);
        put_u64(&mut payload, 24, unk_24_val);
        make_raw_boma(0x00DA, &payload)
    }

    fn make_playlist_item(pid: u64, name: &str, extra_bomas: &[Vec<u8>]) -> Vec<u8> {
        let mut bomas = Vec::new();
        bomas.extend_from_slice(&make_str_boma(0x00C8, name, 0));
        for b in extra_bomas {
            bomas.extend_from_slice(b);
        }
        let boma_count = 1 + u32::try_from(extra_bomas.len()).unwrap();
        let mut hdr = vec![0u8; 360];
        hdr[0..4].copy_from_slice(b"lpma");
        put_u32(&mut hdr, 4, 360);
        put_u32(&mut hdr, 8, 360 + u32::try_from(bomas.len()).unwrap());
        put_u32(&mut hdr, 12, boma_count);
        put_u64(&mut hdr, 30, pid);
        hdr.extend_from_slice(&bomas);
        hdr
    }

    fn make_social_profile_item(pid: u64, unk_52: u32, name: &str, handle: &str) -> Vec<u8> {
        let mut bomas = Vec::new();
        bomas.extend_from_slice(&make_str_boma(0x0320, "p.SYNTH01", 0));
        bomas.extend_from_slice(&make_str_boma(0x0321, name, 0));
        bomas.extend_from_slice(&make_str_boma(0x0322, handle, 0));
        let mut hdr = vec![0u8; 136];
        hdr[0..4].copy_from_slice(b"isma");
        put_u32(&mut hdr, 4, 136);
        put_u32(&mut hdr, 8, 136 + u32::try_from(bomas.len()).unwrap());
        put_u32(&mut hdr, 12, 3);
        put_u64(&mut hdr, 16, pid);
        put_u32(&mut hdr, 52, unk_52);
        hdr.extend_from_slice(&bomas);
        hdr
    }

    fn make_list_section(magic: [u8; 4], items: &[Vec<u8>]) -> Vec<u8> {
        let header_size = if magic == *b"Lsma" { 92 } else { 48 };
        let mut hdr = vec![0u8; header_size];
        hdr[0..4].copy_from_slice(&magic);
        put_u32(&mut hdr, 4, u32::try_from(header_size).unwrap());
        put_u32(&mut hdr, 8, u32::try_from(items.len()).unwrap());
        for item in items {
            hdr.extend_from_slice(item);
        }
        hdr
    }

    fn build_synthetic_raw_library() -> RawLibraryFile {
        let album_a = make_album_item(
            0xAA01,
            2,
            0,
            "Moving Pictures",
            "Rush",
            &[make_raw_boma(0x004A, &[0xAA, 0xBB, 0xCC])],
        );
        let album_b = make_album_item(
            0xAA02,
            2,
            1,
            "Permanent Waves",
            "Rush",
            &[make_raw_boma(0x004A, &[0x11, 0x22, 0x33, 0x44, 0x55])],
        );
        let album_c = make_album_item(0xAA03, 2, 2, "Hemispheres", "Rush", &[]);
        let album_list = make_list_section(*b"lama", &[album_a, album_b, album_c]);

        let artist_1 = make_artist_item(0xBB01, 77, "Rush");
        let artist_list = make_list_section(*b"lAma", &[artist_1]);

        let track_1 = make_track_item(
            &TrackSpec {
                pid: 0xCC01,
                album_pid: 0xAA01,
                artist_pid: 0xBB01,
                disc: 1,
                track_num: 2,
                title: "Red Barchetta",
                artist: "Rush",
                album: "Moving Pictures",
            },
            &[],
        );
        let track_2 = make_track_item(
            &TrackSpec {
                pid: 0xCC02,
                album_pid: 0xAA01,
                artist_pid: 0xBB01,
                disc: 1,
                track_num: 1,
                title: "Tom Sawyer",
                artist: "Rush",
                album: "Moving Pictures",
            },
            &[
                make_track_numerics_boma(1, 100),
                make_track_numerics_boma(3, -1),
            ],
        );
        let track_list = make_list_section(*b"ltma", &[track_1, track_2]);

        let playlist_1 = make_playlist_item(
            0xDD01,
            "2112 Essentials",
            &[
                make_ipfa_boma(0xCC02, 42),
                make_compact_ipfa_boma(0xCC01, 99),
            ],
        );
        let playlist_list = make_list_section(*b"lPma", &[playlist_1]);

        let profile_1 = make_social_profile_item(0xEE01, 0x0000_0105, "Rush Überfan", "rush2112");
        let social_list = make_list_section(*b"Lsma", &[profile_1]);

        let mut plma = vec![0u8; 160];
        plma[0..4].copy_from_slice(b"plma");
        put_u32(&mut plma, 4, 160);
        put_u32(&mut plma, 8, 0);

        let mut raw_bytes = make_hfma(2, 1, 3, 1, 0x1111_2222_3333_4444, 20);
        raw_bytes.extend_from_slice(&wrap_hsma(6, &plma));
        raw_bytes.extend_from_slice(&wrap_hsma(4, &album_list));
        raw_bytes.extend_from_slice(&wrap_hsma(5, &artist_list));
        raw_bytes.extend_from_slice(&wrap_hsma(1, &track_list));
        raw_bytes.extend_from_slice(&wrap_hsma(2, &playlist_list));
        raw_bytes.extend_from_slice(&wrap_hsma(15, &social_list));

        RawLibraryFile::from_raw_bytes(&raw_bytes).expect("synthetic raw library should parse")
    }

    fn query_cmd(
        field: Option<&str>,
        entity: Option<&str>,
        value_filter: Option<ValuePredicate>,
    ) -> QueryCommand {
        QueryCommand::Query {
            field: field.map(str::to_string),
            entity: entity.map(str::to_string),
            value_filter,
            layout: OutputLayout::Grouped,
            examples: None,
            tracks: Limit::Capped(5),
        }
    }

    fn list_cmd(
        field: Option<&str>,
        entity: Option<&str>,
        zero_filter: FieldListFilter,
    ) -> QueryCommand {
        QueryCommand::ListFields {
            field: field.map(str::to_string),
            entity: entity.map(str::to_string),
            zero_filter,
        }
    }

    #[test]
    fn alias_and_case_sensitivity_resolution() {
        let raw = build_synthetic_raw_library();

        let sel_album = parse_field_selector("AlbumItemHeader.unk_24").unwrap();
        assert!(sel_album.matches_unknown_field(UnknownSection::AlbumItem, "unk_24"));
        assert!(!sel_album.matches_unknown_field(UnknownSection::ArtistItem, "unk_24"));

        let sel_artist = parse_field_selector("ArtistItemHeader.unk_24").unwrap();
        assert!(sel_artist.matches_unknown_field(UnknownSection::ArtistItem, "unk_24"));
        assert!(!sel_artist.matches_unknown_field(UnknownSection::AlbumItem, "unk_24"));

        let sel_boma_str = parse_field_selector("boma::str.unk_12").unwrap();
        assert!(sel_boma_str.matches_unknown_field(UnknownSection::BomaString, "unk_12"));

        let sel_plma_sub = parse_field_selector("plma::boma:0x01F6").unwrap();
        assert!(sel_plma_sub.matches_unhandled_boma(UnknownSection::PlmaBoma, 0x01F6));

        let err_ambig = query_unknowns(&raw, &query_cmd(Some("unk_24"), None, None))
            .unwrap_err()
            .to_string();
        assert!(err_ambig.contains("ambiguous field `unk_24`"));
        assert!(err_ambig.contains("iama.unk_24"));
        assert!(err_ambig.contains("iAma.unk_24"));

        let unique_res = query_unknowns(&raw, &query_cmd(Some("unk_300"), None, None)).unwrap();
        assert!(matches!(
            unique_res.results,
            QueryResults::GroupedByValue { .. }
        ));

        assert!(
            query_unknowns(&raw, &query_cmd(Some("iama.nonexistent_field"), None, None)).is_err()
        );
    }

    #[test]
    fn value_bucketing_and_album_context() {
        let raw = build_synthetic_raw_library();
        let report = query_unknowns(&raw, &query_cmd(Some("iama.unk_28"), None, None)).unwrap();

        let QueryResults::GroupedByValue { fields, .. } = report.results else {
            panic!("expected GroupedByValue");
        };
        assert_eq!(fields.len(), 1);
        let group = &fields[0];
        assert_eq!(group.total_instances, 3);
        assert_eq!(group.nonzero_instances, 2);
        assert_eq!(group.distinct_values, 3);

        let moving_pictures = group
            .buckets
            .iter()
            .find(|b| b.is_zero)
            .expect("zero bucket should be included by default on single-field query");
        let EntityContext::Album {
            title,
            artist,
            track_count,
            sample_tracks,
            ..
        } = &moving_pictures.examples[0].entity
        else {
            panic!("expected Album context");
        };
        assert_eq!(title.as_deref(), Some("Moving Pictures"));
        assert_eq!(artist.as_deref(), Some("Rush"));
        assert_eq!(*track_count, 2);
        assert_eq!(sample_tracks[0].title.as_deref(), Some("Tom Sawyer"));
        assert_eq!(sample_tracks[1].title.as_deref(), Some("Red Barchetta"));

        let nonzero_report = query_unknowns(
            &raw,
            &query_cmd(Some("iama.unk_28"), None, Some(ValuePredicate::NonZero)),
        )
        .unwrap();
        let QueryResults::GroupedByValue { fields, .. } = nonzero_report.results else {
            panic!("expected GroupedByValue");
        };
        assert_eq!(fields[0].matched_instances, 2);
        assert!(fields[0].buckets.iter().all(|b| !b.is_zero));
    }

    #[test]
    fn track_numerics_multi_subrecord_attribution() {
        let raw = build_synthetic_raw_library();
        let report = query_unknowns(
            &raw,
            &QueryCommand::Query {
                field: Some("TrackNumerics.unk_300".into()),
                entity: None,
                value_filter: None,
                layout: OutputLayout::Flat,
                examples: None,
                tracks: Limit::Capped(5),
            },
        )
        .unwrap();

        let QueryResults::Flat { matches, .. } = report.results else {
            panic!("expected Flat");
        };
        assert_eq!(matches.len(), 2);
        let subcontexts: Vec<&str> = matches
            .iter()
            .filter_map(|m| m.subcontext.as_deref())
            .collect();
        assert!(
            subcontexts
                .iter()
                .any(|s| s.contains("TrackNumerics(subrecord_kind=1)"))
        );
        assert!(
            subcontexts
                .iter()
                .any(|s| s.contains("TrackNumerics(subrecord_kind=3)"))
        );
        assert!(matches.iter().all(|m| matches!(
            &m.entity,
            EntityContext::Track { title: Some(t), .. } if t == "Tom Sawyer"
        )));
    }

    #[test]
    fn playlist_ipfa_and_compact_ipfa_attribution() {
        let raw = build_synthetic_raw_library();
        let ipfa_report = query_unknowns(
            &raw,
            &query_cmd(Some("PlaylistTrackItem.unk_28_40"), None, None),
        )
        .unwrap();
        let QueryResults::GroupedByValue { fields, .. } = ipfa_report.results else {
            panic!("expected GroupedByValue");
        };
        assert_eq!(fields[0].section, "ipfa");
        assert_eq!(fields[0].matched_instances, 1);
        let EntityContext::PlaylistTrack {
            playlist_name,
            track_title,
            track_artist,
            ..
        } = &fields[0].buckets[0].examples[0].entity
        else {
            panic!("expected PlaylistTrack");
        };
        assert_eq!(playlist_name.as_deref(), Some("2112 Essentials"));
        assert_eq!(track_title.as_deref(), Some("Tom Sawyer"));
        assert_eq!(track_artist.as_deref(), Some("Rush"));

        let compact_report =
            query_unknowns(&raw, &query_cmd(Some("IPfa.unk_24_end"), None, None)).unwrap();
        let QueryResults::GroupedByValue { fields, .. } = compact_report.results else {
            panic!("expected GroupedByValue");
        };
        assert_eq!(fields[0].section, "IPfa");
        assert_eq!(fields[0].matched_instances, 1);
        assert_eq!(fields[0].offset_info, "24..end (8 bytes)");
    }

    #[test]
    fn entity_only_queries_and_zero_filtering() {
        let raw = build_synthetic_raw_library();
        let default_res =
            query_unknowns(&raw, &query_cmd(None, Some("album:Moving Pictures"), None)).unwrap();
        let QueryResults::GroupedByEntity { entities } = default_res.results else {
            panic!("expected GroupedByEntity");
        };
        assert_eq!(entities.len(), 1);
        assert!(entities[0].fields.iter().all(|f| !f.is_zero));

        let with_zero = query_unknowns(
            &raw,
            &query_cmd(
                None,
                Some("album:Moving Pictures"),
                Some(ValuePredicate::IncludeZero),
            ),
        )
        .unwrap();
        let QueryResults::GroupedByEntity { entities } = with_zero.results else {
            panic!("expected GroupedByEntity");
        };
        assert!(entities[0].fields.iter().any(|f| f.is_zero));

        let lib_res = query_unknowns(&raw, &query_cmd(None, Some("library"), None)).unwrap();
        let QueryResults::GroupedByEntity { entities } = lib_res.results else {
            panic!("expected GroupedByEntity");
        };
        assert_eq!(entities.len(), 1);
        assert!(matches!(entities[0].entity, EntityContext::Library { .. }));
        assert!(
            entities[0]
                .fields
                .iter()
                .any(|f| f.section == "hfma(outer)")
        );
    }

    #[test]
    fn only_zeros_across_query_modes_and_list_fields() {
        let raw = build_synthetic_raw_library();

        // Single field: only the 1 zero album (Moving Pictures) out of 3.
        let single = query_unknowns(
            &raw,
            &query_cmd(Some("iama.unk_28"), None, Some(ValuePredicate::OnlyZeros)),
        )
        .unwrap();
        assert_eq!(
            single.zero_filter_mode,
            "only zero occurrences (--only-zeros)"
        );
        let QueryResults::GroupedByValue { fields, .. } = single.results else {
            panic!("expected GroupedByValue");
        };
        assert_eq!(fields.len(), 1);
        assert_eq!(fields[0].matched_instances, 1);
        assert_eq!(fields[0].total_instances, 3);
        assert_eq!(fields[0].nonzero_instances, 2);
        assert!(fields[0].buckets.iter().all(|b| b.is_zero));

        // Multi-field: includes both mixed (iama.unk_28: 1/3) and all-zero (iama.unk_44_64: 3/3),
        // excludes always-nonzero (iama.unk_24: 0/3).
        let multi = query_unknowns(
            &raw,
            &query_cmd(Some("iama.*"), None, Some(ValuePredicate::OnlyZeros)),
        )
        .unwrap();
        let QueryResults::GroupedByValue { fields, .. } = multi.results else {
            panic!("expected GroupedByValue");
        };
        assert!(fields.iter().any(|f| f.field_name == "unk_28"));
        assert!(fields.iter().any(|f| f.field_name == "unk_44_64"));
        assert!(!fields.iter().any(|f| f.field_name == "unk_24"));
        assert!(fields.iter().all(|f| f.buckets.iter().all(|b| b.is_zero)));

        // Entity-only: only zero-valued fields on Moving Pictures (no absent 0-byte tails!).
        let ent = query_unknowns(
            &raw,
            &query_cmd(
                None,
                Some("album:Moving Pictures"),
                Some(ValuePredicate::OnlyZeros),
            ),
        )
        .unwrap();
        let QueryResults::GroupedByEntity { entities } = ent.results else {
            panic!("expected GroupedByEntity");
        };
        assert_eq!(entities.len(), 1);
        assert!(!entities[0].fields.is_empty());
        assert!(entities[0].fields.iter().all(|f| f.is_zero));
        assert!(entities[0].fields.iter().all(|f| !f.value.is_empty()));
    }

    #[test]
    fn list_fields_honors_selector_and_zero_filters() {
        let raw = build_synthetic_raw_library();

        // --list-fields --only-zeros with -f 'iama.*': ONLY 100% zero fields (excludes mixed unk_28!).
        let list_zeros = query_unknowns(
            &raw,
            &list_cmd(Some("iama.*"), None, FieldListFilter::OnlyZeros),
        )
        .unwrap();
        assert!(
            list_zeros
                .to_string()
                .contains("Zero filter: only all-zero fields (--only-zeros)")
        );
        let QueryResults::FieldList { fields } = list_zeros.results else {
            panic!("expected FieldList");
        };
        assert!(fields.iter().all(|f| f.section == "iama"));
        assert!(fields.iter().all(|f| f.nonzero_instances == 0));
        assert!(fields.iter().any(|f| f.field_name == "unk_44_64"));
        assert!(!fields.iter().any(|f| f.field_name == "unk_28"));
        assert!(!fields.iter().any(|f| f.field_name == "unk_tail"));

        // --list-fields --nonzero with -f 'iama.*': only fields with >= 1 non-zero value.
        let list_nz = query_unknowns(
            &raw,
            &list_cmd(Some("iama.*"), None, FieldListFilter::NonZero),
        )
        .unwrap();
        assert!(
            list_nz
                .to_string()
                .contains("Zero filter: exclude all-zero fields (--nonzero)")
        );
        let QueryResults::FieldList { fields } = list_nz.results else {
            panic!("expected FieldList");
        };
        assert!(fields.iter().all(|f| f.section == "iama"));
        assert!(fields.iter().all(|f| f.nonzero_instances > 0));
        assert!(fields.iter().any(|f| f.field_name == "unk_28"));
        assert!(!fields.iter().any(|f| f.field_name == "unk_44_64"));

        // --list-fields validates field typos!
        assert!(
            query_unknowns(
                &raw,
                &list_cmd(Some("iama.typo_field"), None, FieldListFilter::All),
            )
            .is_err()
        );
    }

    #[test]
    fn empty_zero_byte_tails_and_value_zero_and_known_boma_honesty() {
        let raw = build_synthetic_raw_library();

        // Absent 0-byte tails (TrackNumerics.unk_tail) do NOT appear in --list-fields,
        // yet direct query succeeds cleanly noting the empty 0-byte tail count.
        let list_tn = query_unknowns(
            &raw,
            &list_cmd(Some("TrackNumerics.*"), None, FieldListFilter::All),
        )
        .unwrap();
        let QueryResults::FieldList { fields } = list_tn.results else {
            panic!("expected FieldList");
        };
        assert!(!fields.iter().any(|f| f.field_name == "unk_tail"));

        let empty_tail =
            query_unknowns(&raw, &query_cmd(Some("TrackNumerics.unk_tail"), None, None)).unwrap();
        let QueryResults::GroupedByValue {
            ref fields,
            empty_tail_instances,
        } = empty_tail.results
        else {
            panic!("expected GroupedByValue");
        };
        assert!(fields.is_empty());
        assert_eq!(empty_tail_instances, 2);
        assert!(
            empty_tail
                .to_string()
                .contains("2 empty 0-byte tail instance(s)")
        );

        // Multi-field / entity `-v 0` is NOT silently vetoed by the multi-field zero default!
        let multi_v0 = query_unknowns(
            &raw,
            &query_cmd(
                Some("iama.*"),
                None,
                Some(ValuePredicate::Exact("0".into())),
            ),
        )
        .unwrap();
        let QueryResults::GroupedByValue { fields, .. } = multi_v0.results else {
            panic!("expected GroupedByValue");
        };
        assert!(fields.iter().any(|f| f.field_name == "unk_28"));

        // `-f boma` alias expands to all `*::boma` sections (not bare empty "boma").
        let boma_alias = query_unknowns(
            &raw,
            &query_cmd(Some("boma"), None, Some(ValuePredicate::IncludeZero)),
        )
        .unwrap();
        let QueryResults::GroupedByValue { fields, .. } = boma_alias.results else {
            panic!("expected GroupedByValue");
        };
        assert!(fields.iter().any(|f| f.section == "iama::boma"));
        assert!(fields.iter().any(|f| f.section == "itma::boma"));

        // Querying an already-decoded boma subtype (0x0001 = TrackNumerics) explains why.
        let err = query_unknowns(&raw, &query_cmd(Some("boma:0x0001"), None, None))
            .unwrap_err()
            .to_string();
        assert!(err.contains("already decoded"));
        assert!(err.contains("TrackNumerics"));
    }

    #[test]
    fn unhandled_boma_and_value_matching() {
        let raw = build_synthetic_raw_library();
        let boma_res = query_unknowns(
            &raw,
            &query_cmd(
                Some("boma:0x004A"),
                None,
                Some(ValuePredicate::Exact("aa bb cc".into())),
            ),
        )
        .unwrap();
        let QueryResults::GroupedByValue { fields, .. } = boma_res.results else {
            panic!("expected GroupedByValue");
        };
        assert_eq!(fields[0].section, "iama::boma");
        assert_eq!(fields[0].buckets[0].value, "aabbcc");

        assert!(matches_value_filter("2 (0x00000002)", "2"));
        assert!(matches_value_filter("2 (0x00000002)", "0x2"));
        assert!(matches_value_filter("2 (0x00000002)", "0x00000002"));
        assert!(matches_value_filter("-1 (0xFFFFFFFF)", "-1"));
        assert!(matches_value_filter("-1 (0xFFFFFFFF)", "0xFFFFFFFF"));
        assert!(matches_value_filter("aabbcc", "AABBCC"));
        assert!(matches_value_filter("aabbcc", "aa bb cc"));
        assert!(!matches_value_filter("2 (0x00000002)", "3"));
    }

    #[test]
    fn list_fields_and_json_serialization() {
        let raw = build_synthetic_raw_library();
        let report = query_unknowns(&raw, &list_cmd(None, None, FieldListFilter::All)).unwrap();
        let QueryResults::FieldList { ref fields } = report.results else {
            panic!("expected FieldList");
        };
        assert!(
            fields.iter().any(|f| f.section == "iama"
                && f.field_name == "unk_28"
                && f.nonzero_instances == 2)
        );
        assert!(
            fields
                .iter()
                .any(|f| f.section == "iama::boma" && f.field_name == "0x004A")
        );

        let json = serde_json::to_string_pretty(&report).unwrap();
        assert!(json.contains("FieldList"));
        assert!(json.contains("0x004A"));
        let list_text = report.to_string();
        assert!(!list_text.contains("Zero filter:"));
        assert!(list_text.contains("3..=5 bytes"));
    }

    #[test]
    fn field_and_disjoint_or_missing_entity_returns_empty_not_error() {
        let raw = build_synthetic_raw_library();

        let no_such_album = query_unknowns(
            &raw,
            &query_cmd(Some("iama.unk_28"), Some("ZZZ_NO_SUCH_ALBUM"), None),
        )
        .unwrap();
        let QueryResults::GroupedByValue { fields, .. } = &no_such_album.results else {
            panic!("expected GroupedByValue");
        };
        assert!(fields.is_empty());
        assert!(
            no_such_album
                .to_string()
                .contains("No matching occurrences")
        );

        let disjoint_track = query_unknowns(
            &raw,
            &query_cmd(Some("iama.unk_28"), Some("track:Tom Sawyer"), None),
        )
        .unwrap();
        assert!(matches!(
            disjoint_track.results,
            QueryResults::GroupedByValue { ref fields, .. } if fields.is_empty()
        ));

        let genuine_typo = query_unknowns(
            &raw,
            &query_cmd(Some("iama.typo_field"), Some("album:Moving Pictures"), None),
        )
        .unwrap_err()
        .to_string();
        assert!(genuine_typo.contains("unknown field `typo_field`"));
    }

    #[test]
    fn boma_wildcard_and_hex_without_prefix_selectors() {
        let raw = build_synthetic_raw_library();

        let iama_boma_all = query_unknowns(
            &raw,
            &query_cmd(
                Some("iama::boma.*"),
                None,
                Some(ValuePredicate::IncludeZero),
            ),
        )
        .unwrap();
        let QueryResults::GroupedByValue { fields, .. } = &iama_boma_all.results else {
            panic!("expected GroupedByValue");
        };
        assert!(fields.iter().any(|f| f.field_name == "unk_16_end"));
        let boma_004a = fields.iter().find(|f| f.field_name == "0x004A").unwrap();
        assert_eq!(boma_004a.offset_info, "3..=5 bytes");

        let all_parent_boma = query_unknowns(
            &raw,
            &query_cmd(Some("*::boma.*"), None, Some(ValuePredicate::IncludeZero)),
        )
        .unwrap();
        let QueryResults::GroupedByValue {
            fields: star_fields,
            ..
        } = &all_parent_boma.results
        else {
            panic!("expected GroupedByValue");
        };
        assert!(star_fields.iter().any(|f| f.section == "itma::boma"));
        assert!(star_fields.iter().any(|f| f.section == "iama::boma"));

        let no_0x = query_unknowns(&raw, &query_cmd(Some("iama::boma:4A"), None, None)).unwrap();
        let QueryResults::GroupedByValue {
            fields: hex_fields, ..
        } = &no_0x.results
        else {
            panic!("expected GroupedByValue");
        };
        assert_eq!(hex_fields.len(), 1);
        assert_eq!(hex_fields[0].matched_instances, 2);
    }

    #[test]
    fn artist_social_profile_unicode_and_display_details() {
        let raw = build_synthetic_raw_library();

        let album_entity =
            query_unknowns(&raw, &query_cmd(None, Some("album:Moving Pictures"), None)).unwrap();
        let QueryResults::GroupedByEntity { entities } = &album_entity.results else {
            panic!("expected GroupedByEntity");
        };
        assert!(
            entities[0]
                .fields
                .iter()
                .any(|f| f.section == "iama::boma" && f.field_name == "0x004A")
        );

        let artist_res = query_unknowns(
            &raw,
            &query_cmd(Some("ArtistItemHeader.unk_24"), None, None),
        )
        .unwrap();
        let artist_text = artist_res.to_string();
        assert!(artist_text.contains("[ArtistItemHeader, ArtistItem]"));
        assert!(artist_text.contains("Rush"));

        let track_res =
            query_unknowns(&raw, &query_cmd(None, Some("track:Tom Sawyer"), None)).unwrap();
        let track_text = track_res.to_string();
        assert!(track_text.contains("media="));
        assert!(track_text.contains("cloud="));
        assert!(track_text.contains("plays="));

        let profile_res =
            query_unknowns(&raw, &query_cmd(None, Some("profile:ÜBER"), None)).unwrap();
        let QueryResults::GroupedByEntity { entities } = &profile_res.results else {
            panic!("expected GroupedByEntity");
        };
        assert_eq!(entities.len(), 1);
        assert!(matches!(
            &entities[0].entity,
            EntityContext::SocialProfile { name: Some(n), .. } if n == "Rush Überfan"
        ));

        let empty_err = query_unknowns(&raw, &query_cmd(None, Some("album:"), None))
            .unwrap_err()
            .to_string();
        assert!(empty_err.contains("missing a search query"));
    }

    #[test]
    fn section_aliases_covers_all_unknown_sections() {
        for &sec in UnknownSection::ALL {
            assert!(
                section_aliases(sec).is_some(),
                "missing CLI section_aliases entry for {sec:?} ({})",
                sec.as_str()
            );
        }
    }

    #[test]
    fn query_unknowns_walks_dcma() {
        use binrw::BinRead;
        use musicdb::sections::HsmaSection;
        use std::io::Cursor;

        let mut raw = build_synthetic_raw_library();

        // Build a valid hsma(subtype=8) wrapping DCma (16 B) + 1 dCma item (24 B)
        let mut child_bytes = Vec::new();
        child_bytes.extend_from_slice(b"DCma");
        child_bytes.extend_from_slice(&16u32.to_le_bytes()); // header_size
        child_bytes.extend_from_slice(&1u32.to_le_bytes()); // item_count
        child_bytes.extend_from_slice(&1u32.to_le_bytes()); // unk_12_end (4 B)
        child_bytes.extend_from_slice(b"dCma");
        child_bytes.extend_from_slice(&24u32.to_le_bytes()); // section_size
        child_bytes.extend_from_slice(&2112u64.to_le_bytes()); // cloud_saga_id
        child_bytes.push(0); // deletion_kind
        child_bytes.push(2); // unk_17
        child_bytes.extend_from_slice(&[0, 0]); // unk_18_20
        child_bytes.extend_from_slice(&1u32.to_le_bytes()); // unk_20

        let total_size = u64::try_from(56 + child_bytes.len()).unwrap();
        let mut hsma_bytes = Vec::new();
        hsma_bytes.extend_from_slice(b"hsma");
        hsma_bytes.extend_from_slice(&56u32.to_le_bytes());
        hsma_bytes.extend_from_slice(&0u32.to_le_bytes());
        hsma_bytes.extend_from_slice(&8u32.to_le_bytes()); // subtype 8 = PendingCloudDeletions
        hsma_bytes.extend_from_slice(&total_size.to_le_bytes());
        hsma_bytes.extend_from_slice(&[0u8; 32]);
        hsma_bytes.extend_from_slice(&child_bytes);

        let hsma = HsmaSection::read_le(&mut Cursor::new(hsma_bytes)).expect("parse hsma DCma");
        raw.sections.push(hsma);

        let item_report =
            query_unknowns(&raw, &query_cmd(Some("dCma.unk_17"), None, None)).expect("dCma.unk_17");
        let QueryResults::GroupedByValue { fields, .. } = item_report.results else {
            panic!("expected GroupedByValue");
        };
        assert_eq!(fields.len(), 1);
        assert_eq!(fields[0].section, "dCma");
        assert_eq!(fields[0].matched_instances, 1);

        let alias_report = query_unknowns(
            &raw,
            &query_cmd(Some("CloudDeletionListHeader.unk_12_end"), None, None),
        )
        .expect("CloudDeletionListHeader.unk_12_end");
        let QueryResults::GroupedByValue {
            fields: hdr_fields, ..
        } = alias_report.results
        else {
            panic!("expected GroupedByValue");
        };
        assert_eq!(hdr_fields.len(), 1);
        assert_eq!(hdr_fields[0].section, "DCma");
    }

    #[test]
    fn query_unknowns_walks_trailing_bytes_and_unknown_hsma_hex() {
        use binrw::BinRead;
        use musicdb::sections::HsmaSection;
        use std::io::Cursor;

        let mut raw = build_synthetic_raw_library();
        raw.trailing_bytes = Unknown::new(vec![0xCA, 0xFE]);

        let mut trailer_hsma_bytes = Vec::new();
        trailer_hsma_bytes.extend_from_slice(b"hsma");
        trailer_hsma_bytes.extend_from_slice(&56u32.to_le_bytes());
        trailer_hsma_bytes.extend_from_slice(&60u32.to_le_bytes());
        trailer_hsma_bytes.extend_from_slice(&10u32.to_le_bytes());
        trailer_hsma_bytes.extend_from_slice(&0u64.to_le_bytes());
        trailer_hsma_bytes.extend_from_slice(&[0u8; 32]);
        trailer_hsma_bytes.extend_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF]);
        let trailer_hsma =
            HsmaSection::read_le(&mut Cursor::new(trailer_hsma_bytes)).expect("parse hsma Trailer");
        raw.sections.push(trailer_hsma);

        let trailing = query_unknowns(
            &raw,
            &query_cmd(
                Some("file.trailing_bytes"),
                None,
                Some(ValuePredicate::Exact("ca fe".into())),
            ),
        )
        .expect("file.trailing_bytes");
        let QueryResults::GroupedByValue { fields, .. } = trailing.results else {
            panic!("expected GroupedByValue");
        };
        assert_eq!(fields.len(), 1);
        assert_eq!(fields[0].buckets[0].value, "cafe");

        let trailer = query_unknowns(
            &raw,
            &query_cmd(
                Some("hsma.unknown_child_10"),
                None,
                Some(ValuePredicate::Exact("de ad be ef".into())),
            ),
        )
        .expect("hsma.unknown_child_10");
        let QueryResults::GroupedByValue { fields, .. } = trailer.results else {
            panic!("expected GroupedByValue");
        };
        assert_eq!(fields.len(), 1);
        assert_eq!(fields[0].buckets[0].value, "deadbeef");
    }
}
