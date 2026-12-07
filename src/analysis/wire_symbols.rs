//! Machine-readable wire symbol catalog emitted by `musicdb dump-raw --symbols`.
//!
//! All lookup tables are derived directly from the crate's typed enums and `bitflags!`
//! definitions, paired with a flat declarative `field_rules` table so generic external
//! enrichers (`docs/enrich-raw.jq` and `docs/enrich-raw.py`) require zero hardcoded
//! `musicdb` struct or field names.

use std::collections::BTreeMap;

use bitflags::Flags;
use musicdb::sections::BomaSubtype;
use musicdb::{
    ArtworkImageFormat, AudioTraits, CatalogAlbumType, CloudDeletionKind, CloudLibraryState,
    CloudStatus, ContentRating, DistinguishedPlaylistKind, DownloadedStatus, EmbeddedArtworkKind,
    MediaKind, MediaKindFlags, PlaylistShareMode, SectionKind, SmartConjunction, SmartField,
    SmartLimitUnit, SmartOperatorFlags, SmartSelectionMethod, SuggestionFlags,
};
use serde::Serialize;

/// Embedded `jq` script that enriches `musicdb dump-raw` JSON using `--symbols`.
pub(crate) const JQ_ENRICHMENT_SCRIPT: &str = include_str!("../../docs/enrich-raw.jq");

/// Embedded Python script that enriches `musicdb dump-raw` JSON using `--symbols`.
pub(crate) const PYTHON_ENRICHMENT_SCRIPT: &str = include_str!("../../docs/enrich-raw.py");

/// Schema version for [`WireSymbols`] JSON output.
pub(crate) const WIRE_SYMBOLS_SCHEMA_VERSION: u32 = 1;

/// Complete wire symbol catalog and field-binding rules for `musicdb dump-raw --symbols`.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct WireSymbols {
    pub(crate) schema_version: u32,
    pub(crate) crate_version: &'static str,
    pub(crate) enums: BTreeMap<&'static str, BTreeMap<String, String>>,
    pub(crate) bitflags: BTreeMap<&'static str, Vec<BitflagEntry>>,
    pub(crate) field_rules: Vec<FieldRule>,
}

/// Single bitflag constant extracted from `bitflags::Flags::FLAGS`.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct BitflagEntry {
    pub(crate) name: &'static str,
    pub(crate) bits: u32,
    pub(crate) is_single_bit: bool,
}

/// Declarative rule telling generic enrichers how to humanize a raw AST numeric key.
///
/// When `table` is omitted, it defaults to `field`.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct FieldRule {
    pub(crate) field: &'static str,
    pub(crate) kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) table: Option<&'static str>,
    pub(crate) hex_width: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) pair_with: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) enum_table: Option<&'static str>,
}

impl FieldRule {
    fn enum_field(field: &'static str, table: &'static str, hex_width: usize) -> Self {
        Self {
            field,
            kind: "enum",
            table: (table != field).then_some(table),
            hex_width,
            pair_with: None,
            enum_table: None,
        }
    }

    fn bitflags_field(field: &'static str, table: &'static str, hex_width: usize) -> Self {
        Self {
            field,
            kind: "bitflags",
            table: (table != field).then_some(table),
            hex_width,
            pair_with: None,
            enum_table: None,
        }
    }

    #[cfg(test)]
    fn resolved_table(&self) -> &'static str {
        self.table.unwrap_or(self.field)
    }
}

fn collect_u8_enum<T, F>(from_raw: F, is_known: impl Fn(&T) -> bool) -> BTreeMap<String, String>
where
    T: std::fmt::Display,
    F: Fn(u8) -> T,
{
    let mut map = BTreeMap::new();
    for raw in 0..=u8::MAX {
        let value = from_raw(raw);
        if is_known(&value) {
            map.insert(raw.to_string(), format!("0x{raw:02X} {value} [{raw}]"));
        }
    }
    map
}

fn collect_u16_enum<T, F>(from_raw: F, is_known: impl Fn(&T) -> bool) -> BTreeMap<String, String>
where
    T: std::fmt::Display,
    F: Fn(u16) -> T,
{
    let mut map = BTreeMap::new();
    for raw in 0..=u16::MAX {
        let value = from_raw(raw);
        if is_known(&value) {
            map.insert(raw.to_string(), format!("0x{raw:04X} {value} [{raw}]"));
        }
    }
    map
}

fn collect_u32_enum<T, F>(
    max_raw: u32,
    hex_width: usize,
    from_raw: F,
    is_known: impl Fn(&T) -> bool,
) -> BTreeMap<String, String>
where
    T: std::fmt::Display,
    F: Fn(u32) -> T,
{
    let mut map = BTreeMap::new();
    for raw in 0..=max_raw {
        let value = from_raw(raw);
        if is_known(&value) {
            map.insert(
                raw.to_string(),
                format!("0x{raw:0hex_width$X} {value} [{raw}]"),
            );
        }
    }
    map
}

fn collect_embedded_artwork_kind() -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for raw in i16::MIN..=i16::MAX {
        let value = EmbeddedArtworkKind::from(raw);
        if !matches!(value, EmbeddedArtworkKind::Unknown(_)) {
            let bits = u16::from_ne_bytes(raw.to_ne_bytes());
            map.insert(raw.to_string(), format!("0x{bits:04X} {value} [{raw}]"));
        }
    }
    map
}

fn collect_media_kind() -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for flag in MediaKindFlags::FLAGS {
        let raw = flag.value().bits();
        let value = MediaKind::from(raw);
        if !matches!(value, MediaKind::Unknown(_)) {
            map.insert(raw.to_string(), format!("0x{raw:08X} {value} [{raw}]"));
        }
    }
    map
}

fn collect_boma_subtypes() -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for raw in 0..=u32::from(u16::MAX) {
        let subtype = BomaSubtype::from(raw);
        if matches!(subtype, BomaSubtype::Unknown(_)) {
            continue;
        }
        let variant = match serde_json::to_value(subtype) {
            Ok(serde_json::Value::String(s)) => s,
            _ => subtype.name().to_string(),
        };
        map.insert(
            raw.to_string(),
            format!("0x{raw:04X} {variant} ({}) [{raw}]", subtype.name()),
        );
    }
    map
}

fn collect_smart_fields() -> BTreeMap<String, String> {
    let mut map = collect_u32_enum(u32::from(u16::MAX), 4, SmartField::from, |v| {
        !matches!(v, SmartField::Unknown(_))
    });
    map.entry("0".to_string())
        .or_insert_with(|| "0x0000 NestedRuleGroup [0]".to_string());
    map
}

fn collect_smart_selection_methods() -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for method in 0..=u8::MAX {
        for negate in 0..=1u8 {
            let decoded = SmartSelectionMethod::from((method, negate));
            if matches!(decoded, SmartSelectionMethod::Unknown { .. }) {
                continue;
            }
            map.insert(
                format!("{method}:{negate}"),
                format!("0x{method:02X} {decoded} [{method}, negate={negate}]"),
            );
        }
    }
    map
}

fn collect_bitflags<F>() -> Vec<BitflagEntry>
where
    F: Flags,
    F::Bits: Into<u32> + Copy,
{
    F::FLAGS
        .iter()
        .map(|flag| {
            let bits: u32 = flag.value().bits().into();
            BitflagEntry {
                name: flag.name(),
                bits,
                is_single_bit: bits.is_power_of_two(),
            }
        })
        .collect()
}

#[expect(
    clippy::too_many_lines,
    reason = "flat 1-to-1 wire enum registry table"
)]
fn collect_all_enums() -> BTreeMap<&'static str, BTreeMap<String, String>> {
    let max_u16 = u32::from(u16::MAX);
    BTreeMap::from([
        (
            "section_kind",
            collect_u32_enum(max_u16, 2, SectionKind::from, |v| {
                !matches!(v, SectionKind::Unknown(_))
            }),
        ),
        ("boma_subtype", collect_boma_subtypes()),
        (
            "cloud_status",
            collect_u8_enum(CloudStatus::from, |v| !matches!(v, CloudStatus::Unknown(_))),
        ),
        (
            "downloaded_status",
            collect_u8_enum(DownloadedStatus::from, |v| {
                !matches!(v, DownloadedStatus::Unknown(_))
            }),
        ),
        (
            "content_rating",
            collect_u8_enum(ContentRating::from, |v| {
                !matches!(v, ContentRating::Unknown(_))
            }),
        ),
        (
            "catalog_album_type",
            collect_u32_enum(max_u16, 2, CatalogAlbumType::from, |v| {
                !matches!(v, CatalogAlbumType::Unknown(_))
            }),
        ),
        (
            "cloud_deletion_kind",
            collect_u8_enum(CloudDeletionKind::from, |v| {
                !matches!(v, CloudDeletionKind::Unknown(_))
            }),
        ),
        ("media_kind", collect_media_kind()),
        (
            "cloud_library_state",
            collect_u32_enum(max_u16, 2, CloudLibraryState::from, |v| {
                !matches!(v, CloudLibraryState::Unknown(_))
            }),
        ),
        ("embedded_artwork_kind", collect_embedded_artwork_kind()),
        (
            "artwork_image_format",
            collect_u32_enum(max_u16, 2, ArtworkImageFormat::from, |v| {
                !matches!(v, ArtworkImageFormat::Unknown(_))
            }),
        ),
        (
            "playlist_share_mode",
            collect_u32_enum(max_u16, 2, PlaylistShareMode::from, |v| {
                !matches!(v, PlaylistShareMode::Unknown(_))
            }),
        ),
        (
            "distinguished_playlist_kind",
            collect_u16_enum(DistinguishedPlaylistKind::from, |v| {
                !matches!(v, DistinguishedPlaylistKind::Other(_))
            }),
        ),
        (
            "smart_limit_unit",
            collect_u8_enum(SmartLimitUnit::from, |v| {
                !matches!(v, SmartLimitUnit::Unknown(_))
            }),
        ),
        (
            "smart_conjunction",
            BTreeMap::from([
                (
                    "0".to_string(),
                    format!("0x00 {} [0]", SmartConjunction::All),
                ),
                (
                    "1".to_string(),
                    format!("0x01 {} [1]", SmartConjunction::Any),
                ),
            ]),
        ),
        ("smart_field", collect_smart_fields()),
        ("smart_selection_method", collect_smart_selection_methods()),
    ])
}

fn build_field_rules() -> Vec<FieldRule> {
    vec![
        FieldRule::enum_field("section_kind", "section_kind", 2),
        FieldRule::enum_field("subtype", "boma_subtype", 4),
        FieldRule::enum_field("cloud_library_state", "cloud_library_state", 2),
        FieldRule::enum_field("downloaded_status", "downloaded_status", 2),
        FieldRule::enum_field("cloud_status", "cloud_status", 2),
        FieldRule::enum_field("content_rating", "content_rating", 2),
        FieldRule::bitflags_field("suggestion_flag", "suggestion_flags", 4),
        FieldRule {
            field: "media_kind",
            kind: "bitflags",
            table: Some("media_kind_flags"),
            hex_width: 8,
            pair_with: None,
            enum_table: Some("media_kind"),
        },
        FieldRule::bitflags_field("audio_traits", "audio_traits", 2),
        FieldRule::bitflags_field("downloaded_audio_traits", "audio_traits", 2),
        FieldRule::enum_field("artwork_image_format", "artwork_image_format", 2),
        FieldRule::enum_field("has_embedded_artwork", "embedded_artwork_kind", 4),
        FieldRule::enum_field("catalog_album_type", "catalog_album_type", 2),
        FieldRule::enum_field("distinguished_kind", "distinguished_playlist_kind", 4),
        FieldRule::enum_field("cloud_share_mode", "playlist_share_mode", 2),
        FieldRule::enum_field("deletion_kind", "cloud_deletion_kind", 2),
        FieldRule::enum_field("limit_unit", "smart_limit_unit", 2),
        FieldRule {
            field: "limit_selection_method",
            kind: "pair_enum",
            table: Some("smart_selection_method"),
            hex_width: 2,
            pair_with: Some("negate_limit_selection_method"),
            enum_table: None,
        },
        FieldRule::enum_field("conjunction", "smart_conjunction", 2),
        FieldRule::enum_field("field_id", "smart_field", 4),
        FieldRule::bitflags_field("comparison_method", "smart_operator_flags", 8),
    ]
}

/// Builds the complete wire symbol catalog directly from the crate's typed registries.
#[must_use]
pub(crate) fn build_wire_symbols() -> WireSymbols {
    let bitflags = BTreeMap::from([
        ("suggestion_flags", collect_bitflags::<SuggestionFlags>()),
        ("audio_traits", collect_bitflags::<AudioTraits>()),
        ("media_kind_flags", collect_bitflags::<MediaKindFlags>()),
        (
            "smart_operator_flags",
            collect_bitflags::<SmartOperatorFlags>(),
        ),
    ]);

    WireSymbols {
        schema_version: WIRE_SYMBOLS_SCHEMA_VERSION,
        crate_version: env!("CARGO_PKG_VERSION"),
        enums: collect_all_enums(),
        bitflags,
        field_rules: build_field_rules(),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn wire_symbols_contains_core_tables_valid_rules_and_unique_single_bit_flags() {
        let symbols = build_wire_symbols();
        assert_eq!(symbols.schema_version, WIRE_SYMBOLS_SCHEMA_VERSION);
        assert_eq!(
            symbols.enums["boma_subtype"]["54"],
            "0x0036 PlistArtwork (plist_artwork) [54]"
        );
        assert_eq!(symbols.enums["section_kind"]["1"], "0x01 TrackList [1]");
        assert_eq!(symbols.enums["section_kind"]["10"], "0x0A Trailer [10]");
        assert_eq!(
            symbols.enums["embedded_artwork_kind"]["-1"],
            "0xFFFF Embedded [-1]"
        );
        assert_eq!(
            symbols.enums["media_kind"][&0x0010_21B1_u32.to_string()],
            "0x001021B1 AllMusicAndAudio [1057201]"
        );
        assert_eq!(
            symbols.enums["smart_selection_method"]["21:0"],
            "0x15 MostRecentlyAdded [21, negate=0]"
        );

        // Every field rule must have a unique field name, omit redundant `table`,
        // and point to existing symbol table(s); every emitted table must be used.
        let mut seen_fields = HashSet::new();
        let mut used_enums = HashSet::new();
        let mut used_bitflags = HashSet::new();
        for rule in &symbols.field_rules {
            assert!(
                seen_fields.insert(rule.field),
                "duplicate field_rule for `{}`",
                rule.field
            );
            assert_ne!(
                rule.table,
                Some(rule.field),
                "redundant table on field `{}`",
                rule.field
            );
            let table = rule.resolved_table();
            match rule.kind {
                "enum" | "pair_enum" => {
                    assert!(
                        symbols.enums.contains_key(table),
                        "missing enum table {table}"
                    );
                    used_enums.insert(table);
                }
                "bitflags" => {
                    assert!(
                        symbols.bitflags.contains_key(table),
                        "missing bitflags table {table}"
                    );
                    used_bitflags.insert(table);
                    if let Some(et) = rule.enum_table {
                        assert!(symbols.enums.contains_key(et), "missing enum_table {et}");
                        used_enums.insert(et);
                    }
                }
                other => panic!("unexpected rule kind {other}"),
            }
        }
        for name in symbols.enums.keys() {
            assert!(used_enums.contains(name), "unused enum table `{name}`");
        }
        for name in symbols.bitflags.keys() {
            assert!(
                used_bitflags.contains(name),
                "unused bitflags table `{name}`"
            );
        }

        // Single-bit flags within each bitflags table must have distinct powers of 2.
        for (name, entries) in &symbols.bitflags {
            let mut seen_bits = HashSet::new();
            for entry in entries.iter().filter(|e| e.is_single_bit) {
                assert!(entry.bits.is_power_of_two());
                assert!(
                    seen_bits.insert(entry.bits),
                    "{name} has duplicate single-bit constant for 0x{:X}",
                    entry.bits
                );
            }
        }
    }
}
