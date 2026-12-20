//! Property-based round-trip and adversarial parser tests using `proptest`.
//!
//! Verifies both of `musicdb`'s core invariants across randomly generated valid frames and
//! arbitrary/malformed byte slices:
//! 1. Untrusted input never panics, aborts, or triggers unbounded allocations.
//! 2. Any frame or file that parses successfully round-trips byte-for-byte losslessly.

use std::io::Cursor;
use std::sync::OnceLock;

use binrw::{BinRead, BinWrite};
use musicdb::sections::{BomaPayload, BomaSection, SlstSection};
use musicdb::{
    AppleTimestamp, DEFAULT_MUSICDB_KEY, Library, PersistentId, RawLibraryFile,
    compress_and_encrypt_bytes, decrypt_and_decompress_bytes,
};
use proptest::collection::vec;
use proptest::prelude::*;

fn build_boma_bytes(subtype: u32, extra_header: &[u8], payload: &[u8]) -> Vec<u8> {
    let header_size = 16u32 + u32::try_from(extra_header.len()).unwrap();
    let total_size = header_size + u32::try_from(payload.len()).unwrap();
    let mut out = Vec::with_capacity(usize::try_from(total_size).unwrap());
    out.extend_from_slice(b"boma");
    out.extend_from_slice(&header_size.to_le_bytes());
    out.extend_from_slice(&total_size.to_le_bytes());
    out.extend_from_slice(&subtype.to_le_bytes());
    out.extend_from_slice(extra_header);
    out.extend_from_slice(payload);
    out
}

fn build_slst_bytes(unk_4: u32, conjunction: u32, pad_byte: u8, rules: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::with_capacity(136 + rules.iter().map(Vec::len).sum::<usize>());
    out.extend_from_slice(b"SLst");
    out.extend_from_slice(&unk_4.to_be_bytes());
    out.extend_from_slice(&u32::try_from(rules.len()).unwrap().to_be_bytes());
    out.extend_from_slice(&conjunction.to_be_bytes());
    out.extend_from_slice(&[pad_byte; 120]);
    for rule in rules {
        out.extend_from_slice(rule);
    }
    out
}

fn build_slst_rule_bytes(
    field_id: u32,
    comparison_method: u32,
    is_nested_marker: u32,
    unk_44: u32,
    unk_48: u32,
    child: &[u8],
) -> Vec<u8> {
    let mut out = Vec::with_capacity(56 + child.len());
    out.extend_from_slice(&field_id.to_be_bytes());
    out.extend_from_slice(&comparison_method.to_be_bytes());
    out.extend_from_slice(&is_nested_marker.to_be_bytes());
    out.extend_from_slice(&[0u8; 32]);
    out.extend_from_slice(&unk_44.to_be_bytes());
    out.extend_from_slice(&unk_48.to_be_bytes());
    out.extend_from_slice(&u32::try_from(child.len()).unwrap().to_be_bytes());
    out.extend_from_slice(child);
    out
}

fn slst_tree_strategy() -> impl Strategy<Value = Vec<u8>> {
    let leaf_rule = prop_oneof![
        // 68-byte numeric/date/enum rule arguments
        (1u32..500, any::<u32>(), any::<u32>(), any::<u32>(), vec(any::<u8>(), 68..=68),).prop_map(
            |(field_id, cmp, u44, u48, args)| {
                build_slst_rule_bytes(field_id, cmp | 0x0200_0000, 0, u44, u48, &args)
            }
        ),
        // UTF-16BE string rule (including arbitrary Unicode)
        (
            prop_oneof![Just(0x02u32), Just(0x03u32), Just(0x04u32), Just(0x08u32)],
            any::<u32>(),
            vec(any::<char>(), 0..32),
        )
            .prop_map(|(field_id, cmp, chars)| {
                let s: String = chars.into_iter().collect();
                let mut utf16be = Vec::new();
                for unit in s.encode_utf16() {
                    utf16be.extend_from_slice(&unit.to_be_bytes());
                }
                // Bit 0x0100_0000 marks string rules
                build_slst_rule_bytes(
                    field_id,
                    (cmp & !0x0200_0000) | 0x0100_0000,
                    0,
                    1,
                    0,
                    &utf16be,
                )
            }),
        // Fallback raw rule payload
        (1u32..500, any::<u32>(), vec(any::<u8>(), 0..40)).prop_map(|(field_id, cmp, raw)| {
            build_slst_rule_bytes(field_id, cmp, 0, 0, 0, &raw)
        }),
    ];

    leaf_rule
        .prop_recursive(
            3,  // up to 3 levels deep
            16, // max total nodes
            3,  // up to 3 rules per group
            |inner_rule| {
                (any::<u32>(), 0u32..=1, any::<u8>(), vec(inner_rule, 0..=3)).prop_map(
                    |(unk_4, conj, pad, rules)| {
                        let nested = build_slst_bytes(unk_4, conj, pad, &rules);
                        build_slst_rule_bytes(0, 0, 0x0100_0000, 0, 0, &nested)
                    },
                )
            },
        )
        .prop_flat_map(|single_rule| {
            (any::<u32>(), 0u32..=1, any::<u8>(), Just(single_rule))
                .prop_map(|(unk_4, conj, pad, rule)| build_slst_bytes(unk_4, conj, pad, &[rule]))
        })
}

fn structured_boma_bytes_strategy() -> impl Strategy<Value = Vec<u8>> {
    let extra_hdr = prop_oneof![Just(vec![0u8; 4]), vec(any::<u8>(), 4..24)];
    prop_oneof![
        // Structured UTF-16LE string boma (including unpaired surrogates)
        (
            prop_oneof![
                Just(0x0002u32),
                Just(0x0003u32),
                Just(0x0004u32),
                Just(0x00C8u32)
            ],
            extra_hdr.clone(),
            any::<u32>(),
            any::<u32>(),
            vec(any::<u16>(), 0..64),
        )
            .prop_map(|(subtype, extra, counter, unk12, units)| {
                let mut raw_str = Vec::with_capacity(units.len() * 2);
                for u in units {
                    raw_str.extend_from_slice(&u.to_le_bytes());
                }
                let mut payload = Vec::with_capacity(16 + raw_str.len());
                payload.extend_from_slice(&1u32.to_le_bytes()); // UTF-16LE
                payload.extend_from_slice(&u32::try_from(raw_str.len()).unwrap().to_le_bytes());
                payload.extend_from_slice(&counter.to_le_bytes());
                payload.extend_from_slice(&unk12.to_le_bytes());
                payload.extend_from_slice(&raw_str);
                build_boma_bytes(subtype, &extra, &payload)
            }),
        // Structured UTF-8 string boma (arbitrary UTF-8 + invalid byte sequences)
        (
            prop_oneof![Just(0x0002u32), Just(0x0005u32), Just(0x012Cu32)],
            extra_hdr.clone(),
            any::<u32>(),
            any::<u32>(),
            vec(any::<u8>(), 0..64),
        )
            .prop_map(|(subtype, extra, counter, unk12, raw_str)| {
                let mut payload = Vec::with_capacity(16 + raw_str.len());
                payload.extend_from_slice(&2u32.to_le_bytes()); // UTF-8
                payload.extend_from_slice(&u32::try_from(raw_str.len()).unwrap().to_le_bytes());
                payload.extend_from_slice(&counter.to_le_bytes());
                payload.extend_from_slice(&unk12.to_le_bytes());
                payload.extend_from_slice(&raw_str);
                build_boma_bytes(subtype, &extra, &payload)
            }),
        // TrackPlaysSkips (0x0017): 52 bytes + optional forward-compatible tail
        (extra_hdr.clone(), vec(any::<u8>(), 52..68))
            .prop_map(|(extra, payload)| build_boma_bytes(0x0017, &extra, &payload)),
        // VideoInfo (0x0024): 84 bytes + optional forward-compatible tail
        (extra_hdr.clone(), vec(any::<u8>(), 84..100))
            .prop_map(|(extra, payload)| build_boma_bytes(0x0024, &extra, &payload)),
        // SmartPlaylistOptions (0x00CA): 112 bytes + optional forward-compatible tail
        (extra_hdr.clone(), vec(any::<u8>(), 112..128))
            .prop_map(|(extra, payload)| build_boma_bytes(0x00CA, &extra, &payload)),
        // macOS `book` bookmark boma (0x0042): `book` magic + arbitrary TOC/data bytes
        (extra_hdr.clone(), vec(any::<u8>(), 4..160)).prop_map(|(extra, body)| {
            let mut payload = Vec::with_capacity(4 + body.len());
            payload.extend_from_slice(b"book");
            payload.extend_from_slice(&body);
            build_boma_bytes(0x0042, &extra, &payload)
        }),
        // BinaryPlist (0x0135): `bplist00` prefix + arbitrary bytes
        (extra_hdr.clone(), vec(any::<u8>(), 0..96)).prop_map(|(extra, body)| {
            let mut payload = Vec::with_capacity(8 + body.len());
            payload.extend_from_slice(b"bplist00");
            payload.extend_from_slice(&body);
            build_boma_bytes(0x0135, &extra, &payload)
        }),
        // Arbitrary unknown boma subtype + payload
        (0x0400u32..0xFFFF, extra_hdr, vec(any::<u8>(), 0..96))
            .prop_map(|(subtype, extra, payload)| build_boma_bytes(subtype, &extra, &payload)),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn apple_timestamp_roundtrips_and_obeys_sentinel_invariants(
        raw in any::<u32>(),
        tz_offset in -50_400i32..=50_400i32,
        year in any::<u32>(),
    ) {
        let ts = AppleTimestamp::new(raw);
        let mut le = Vec::new();
        ts.write_le(&mut Cursor::new(&mut le)).unwrap();
        prop_assert_eq!(AppleTimestamp::read_le(&mut Cursor::new(&le)).unwrap(), ts);

        let mut be = Vec::new();
        ts.write_be(&mut Cursor::new(&mut be)).unwrap();
        prop_assert_eq!(AppleTimestamp::read_be(&mut Cursor::new(&be)).unwrap(), ts);

        if (86_400..=u32::MAX - 86_400).contains(&raw) {
            let utc = ts.to_utc().unwrap();
            let shifted = ts.to_utc_with_offset(tz_offset).unwrap();
            prop_assert_eq!(utc.as_second() - shifted.as_second(), i64::from(tz_offset));

            let rel = ts.to_utc_release_for_year(year).unwrap();
            if !(1..1904).contains(&year) {
                prop_assert_eq!(rel, utc);
            }
        } else {
            prop_assert_eq!(ts.to_utc(), None);
            prop_assert_eq!(ts.to_utc_with_offset(tz_offset), None);
            prop_assert_eq!(ts.to_utc_release_for_year(year), None);
        }
    }

    #[test]
    fn persistent_id_roundtrips_display_and_from_str(id in any::<u64>()) {
        let pid = PersistentId::new(id);
        let upper = pid.to_string();
        prop_assert_eq!(upper.len(), 16);
        prop_assert_eq!(upper.parse::<PersistentId>().unwrap(), pid);
        prop_assert_eq!(format!("0x{pid:x}").parse::<PersistentId>().unwrap(), pid);
        prop_assert_eq!(format!("  0X{pid:X}  ").parse::<PersistentId>().unwrap(), pid);
        prop_assert_eq!(u64::from(pid), id);
    }

    #[test]
    fn structured_boma_sections_roundtrip_losslessly(raw in structured_boma_bytes_strategy()) {
        let parsed = BomaSection::read_le(&mut Cursor::new(&raw)).unwrap();
        let mut rewritten = Vec::with_capacity(raw.len());
        parsed.write_le(&mut Cursor::new(&mut rewritten)).unwrap();
        prop_assert_eq!(rewritten, raw);
    }

    #[test]
    fn slst_trees_roundtrip_losslessly(raw in slst_tree_strategy()) {
        let parsed = SlstSection::read_be(&mut Cursor::new(&raw)).unwrap();
        let mut rewritten = Vec::with_capacity(raw.len());
        parsed.write_be(&mut Cursor::new(&mut rewritten)).unwrap();
        prop_assert_eq!(&rewritten, &raw);

        // Also wrap inside a 0x00C9 boma and verify full boma round-trip.
        let boma_bytes = build_boma_bytes(0x00C9, &[0; 4], &raw);
        let boma = BomaSection::read_le(&mut Cursor::new(&boma_bytes)).unwrap();
        prop_assert!(matches!(boma.payload, BomaPayload::SmartPlaylistRules(_)));
        let mut boma_out = Vec::with_capacity(boma_bytes.len());
        boma.write_le(&mut Cursor::new(&mut boma_out)).unwrap();
        prop_assert_eq!(&boma_out, &boma_bytes);
    }

    #[test]
    fn structured_book_toc_extracts_path_and_roundtrips(
        segments in vec(vec(proptest::char::range('a', 'z'), 1..12), 1..6),
    ) {
        let parts: Vec<String> = segments
            .into_iter()
            .map(|chars| chars.into_iter().collect())
            .collect();

        // Build a valid macOS `book` bookmark payload with a 0x1004 path array TOC entry.
        let mut data = Vec::new();
        data.extend_from_slice(&0u32.to_le_bytes()); // placeholder for first_toc_rel
        let mut offsets = Vec::with_capacity(parts.len());
        for part in &parts {
            let off = u32::try_from(data.len()).unwrap();
            let bytes = part.as_bytes();
            data.extend_from_slice(&u32::try_from(bytes.len()).unwrap().to_le_bytes());
            data.extend_from_slice(&0x0101u32.to_le_bytes()); // BOOK_TYPE_STRING
            data.extend_from_slice(bytes);
            while !data.len().is_multiple_of(4) {
                data.push(0);
            }
            offsets.push(off);
        }

        let arr_off = u32::try_from(data.len()).unwrap();
        let arr_len = u32::try_from(offsets.len() * 4).unwrap();
        data.extend_from_slice(&arr_len.to_le_bytes());
        data.extend_from_slice(&0x0601u32.to_le_bytes()); // BOOK_TYPE_ARRAY
        for off in offsets {
            data.extend_from_slice(&off.to_le_bytes());
        }

        let toc_rel = u32::try_from(data.len()).unwrap();
        data[0..4].copy_from_slice(&toc_rel.to_le_bytes());
        // TOC header (20 bytes) + 1 entry (12 bytes) = 32 bytes; toc_size = 24 (after 8-byte size+magic)
        data.extend_from_slice(&24u32.to_le_bytes());
        data.extend_from_slice(&0xFFFF_FFFEu32.to_le_bytes()); // BOOK_TOC_MAGIC
        data.extend_from_slice(&1u32.to_le_bytes());
        data.extend_from_slice(&0u32.to_le_bytes()); // next_toc = 0
        data.extend_from_slice(&1u32.to_le_bytes()); // entry_count = 1
        data.extend_from_slice(&0x1004u32.to_le_bytes()); // BOOK_KEY_PATH
        data.extend_from_slice(&arr_off.to_le_bytes());
        data.extend_from_slice(&0u32.to_le_bytes());

        let header_size = 48u32;
        let total_size = header_size + u32::try_from(data.len()).unwrap();
        let mut book = vec![0u8; usize::try_from(header_size).unwrap()];
        book[0..4].copy_from_slice(b"book");
        book[4..8].copy_from_slice(&total_size.to_le_bytes());
        book[12..16].copy_from_slice(&header_size.to_le_bytes());
        book.extend_from_slice(&data);

        let boma_bytes = build_boma_bytes(0x0042, &[0; 4], &book);
        let parsed = BomaSection::read_le(&mut Cursor::new(&boma_bytes)).unwrap();
        let expected_path = format!("/{}", parts.join("/"));
        match &parsed.payload {
            BomaPayload::Book {
                extracted_path,
                raw_bytes,
                ..
            } => {
                prop_assert_eq!(extracted_path.as_deref(), Some(expected_path.as_str()));
                prop_assert_eq!(raw_bytes, &book);
            }
            other => prop_assert!(false, "expected BomaPayload::Book, got {other:?}"),
        }

        let mut rewritten = Vec::with_capacity(boma_bytes.len());
        parsed.write_le(&mut Cursor::new(&mut rewritten)).unwrap();
        prop_assert_eq!(&rewritten, &boma_bytes);
    }

    #[test]
    fn arbitrary_bytes_never_panic_and_valid_parses_roundtrip(
        prefix in prop_oneof![
            Just(b"".as_slice()),
            Just(b"hfma".as_slice()),
            Just(b"hsma".as_slice()),
            Just(b"boma".as_slice()),
            Just(b"SLst".as_slice()),
            Just(b"book".as_slice()),
        ],
        tail in vec(any::<u8>(), 0..512),
    ) {
        let mut buf = Vec::with_capacity(prefix.len() + tail.len());
        buf.extend_from_slice(prefix);
        buf.extend_from_slice(&tail);

        if let Ok(boma) = BomaSection::read_le(&mut Cursor::new(&buf)) {
            let end = usize::try_from(boma.total_size).unwrap();
            if let Some(expected) = buf.get(..end) {
                let mut out = Vec::new();
                boma.write_le(&mut Cursor::new(&mut out)).unwrap();
                prop_assert_eq!(&out, expected);
            }
        }

        if let Ok(slst) = SlstSection::read_be(&mut Cursor::new(&buf)) {
            let mut out = Vec::new();
            slst.write_be(&mut Cursor::new(&mut out)).unwrap();
            let reparsed = SlstSection::read_be(&mut Cursor::new(&out)).unwrap();
            prop_assert_eq!(&reparsed, &slst);
        }

        if let Ok(raw) = RawLibraryFile::from_raw_bytes(&buf) {
            let out = raw.to_raw_bytes().unwrap();
            prop_assert_eq!(&out, &buf);
            let _ = Library::from(raw);
        }

        let _ = decrypt_and_decompress_bytes(&buf, DEFAULT_MUSICDB_KEY);
        let _ = RawLibraryFile::from_encrypted_bytes(&buf);
        let _ = Library::from_bytes(&buf);
    }
}

fn build_utf16le_boma(subtype: u32, text: &str) -> Vec<u8> {
    let str_bytes: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let mut payload = Vec::with_capacity(16 + str_bytes.len());
    payload.extend_from_slice(&1u32.to_le_bytes()); // encoding = UTF-16LE
    payload.extend_from_slice(&u32::try_from(str_bytes.len()).unwrap().to_le_bytes());
    payload.extend_from_slice(&1u32.to_le_bytes());
    payload.extend_from_slice(&0u32.to_le_bytes());
    payload.extend_from_slice(&str_bytes);
    build_boma_bytes(subtype, &[0; 4], &payload)
}

fn build_mini_book(parts: &[&str]) -> Vec<u8> {
    let header_size = 48u32;
    let mut data = vec![0u8; 4]; // first TOC offset placeholder
    let mut item_offsets = Vec::with_capacity(parts.len());
    for part in parts {
        let rel = u32::try_from(data.len()).unwrap();
        item_offsets.push(rel);
        let bytes = part.as_bytes();
        data.extend_from_slice(&u32::try_from(bytes.len()).unwrap().to_le_bytes());
        data.extend_from_slice(&0x0101u32.to_le_bytes());
        data.extend_from_slice(bytes);
    }
    let arr_rel = u32::try_from(data.len()).unwrap();
    data.extend_from_slice(&u32::try_from(item_offsets.len() * 4).unwrap().to_le_bytes());
    data.extend_from_slice(&0x0601u32.to_le_bytes());
    for rel in item_offsets {
        data.extend_from_slice(&rel.to_le_bytes());
    }
    let toc_rel = u32::try_from(data.len()).unwrap();
    data[0..4].copy_from_slice(&toc_rel.to_le_bytes());
    data.extend_from_slice(&32u32.to_le_bytes());
    data.extend_from_slice(&0xFFFF_FFFEu32.to_le_bytes());
    data.extend_from_slice(&0u32.to_le_bytes());
    data.extend_from_slice(&0u32.to_le_bytes());
    data.extend_from_slice(&1u32.to_le_bytes());
    data.extend_from_slice(&0x1004u32.to_le_bytes());
    data.extend_from_slice(&arr_rel.to_le_bytes());
    data.extend_from_slice(&0u32.to_le_bytes());

    let total_size = header_size + u32::try_from(data.len()).unwrap();
    let mut book = vec![0u8; usize::try_from(header_size).unwrap()];
    book[0..4].copy_from_slice(b"book");
    book[4..8].copy_from_slice(&total_size.to_le_bytes());
    book[12..16].copy_from_slice(&header_size.to_le_bytes());
    book.extend_from_slice(&data);
    book
}

fn wrap_hsma(section_kind: u32, child: &[u8]) -> Vec<u8> {
    let total = 56u64 + u64::try_from(child.len()).unwrap();
    let mut out = vec![0u8; 56 + child.len()];
    out[0..4].copy_from_slice(b"hsma");
    out[4..8].copy_from_slice(&56u32.to_le_bytes());
    out[12..16].copy_from_slice(&section_kind.to_le_bytes());
    out[16..24].copy_from_slice(&total.to_le_bytes());
    out[56..].copy_from_slice(child);
    out
}

fn seed_master_section() -> Vec<u8> {
    let media_url = build_utf16le_boma(0x000B, "file://localhost/Users/rush/Music/Media/");
    let mut master = vec![0u8; 160];
    master[0..4].copy_from_slice(b"plma");
    master[4..8].copy_from_slice(&160u32.to_le_bytes());
    master[8..12].copy_from_slice(&1u32.to_le_bytes());
    master.extend_from_slice(&media_url);
    wrap_hsma(6, &master)
}

fn seed_album_section() -> Vec<u8> {
    let title = build_utf16le_boma(0x012C, "Moving Pictures");
    let artist = build_utf16le_boma(0x012D, "Rush");
    let mut item = vec![0u8; 140];
    item[0..4].copy_from_slice(b"iama");
    item[4..8].copy_from_slice(&140u32.to_le_bytes());
    item[8..12].copy_from_slice(
        &(140u32 + u32::try_from(title.len() + artist.len()).unwrap()).to_le_bytes(),
    );
    item[12..16].copy_from_slice(&2u32.to_le_bytes());
    item[16..24].copy_from_slice(&0xAA00_0000_0000_0001u64.to_le_bytes());
    item.extend_from_slice(&title);
    item.extend_from_slice(&artist);
    let mut list = vec![0u8; 48];
    list[0..4].copy_from_slice(b"lama");
    list[4..8].copy_from_slice(&48u32.to_le_bytes());
    list[8..12].copy_from_slice(&1u32.to_le_bytes());
    list.extend_from_slice(&item);
    wrap_hsma(4, &list)
}

fn seed_artist_section() -> Vec<u8> {
    let name = build_utf16le_boma(0x0190, "Rush");
    let mut item = vec![0u8; 124];
    item[0..4].copy_from_slice(b"iAma");
    item[4..8].copy_from_slice(&124u32.to_le_bytes());
    item[8..12].copy_from_slice(&(124u32 + u32::try_from(name.len()).unwrap()).to_le_bytes());
    item[12..16].copy_from_slice(&1u32.to_le_bytes());
    item[16..24].copy_from_slice(&0xBB00_0000_0000_0001u64.to_le_bytes());
    item.extend_from_slice(&name);
    let mut list = vec![0u8; 48];
    list[0..4].copy_from_slice(b"lAma");
    list[4..8].copy_from_slice(&48u32.to_le_bytes());
    list[8..12].copy_from_slice(&1u32.to_le_bytes());
    list.extend_from_slice(&item);
    wrap_hsma(5, &list)
}

fn seed_track_section() -> Vec<u8> {
    let title = build_utf16le_boma(0x0002, "Tom Sawyer");
    let numerics = build_boma_bytes(0x0001, &[0; 4], &[0u8; 364]);
    let plays = build_boma_bytes(0x0017, &[0; 4], &[0u8; 44]);
    let plist_xml = b"<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
        <plist version=\"1.0\"><dict><key>cloud-album-id</key>\
        <string>l.rush-mp</string></dict></plist>";
    let cloud_plist = build_boma_bytes(0x0036, &[0; 4], plist_xml);
    let book = build_boma_bytes(0x0042, &[0; 4], &build_mini_book(&["Users", "rush", "Tom.m4a"]));
    let bomas_len = title.len() + numerics.len() + plays.len() + cloud_plist.len() + book.len();
    let mut item = vec![0u8; 376];
    item[0..4].copy_from_slice(b"itma");
    item[4..8].copy_from_slice(&376u32.to_le_bytes());
    item[8..12].copy_from_slice(&(376u32 + u32::try_from(bomas_len).unwrap()).to_le_bytes());
    item[12..16].copy_from_slice(&5u32.to_le_bytes());
    item[16..24].copy_from_slice(&0xCC00_0000_0000_0001u64.to_le_bytes());
    item[172..180].copy_from_slice(&0xAA00_0000_0000_0001u64.to_le_bytes());
    item[180..188].copy_from_slice(&0xBB00_0000_0000_0001u64.to_le_bytes());
    item.extend_from_slice(&title);
    item.extend_from_slice(&numerics);
    item.extend_from_slice(&plays);
    item.extend_from_slice(&cloud_plist);
    item.extend_from_slice(&book);
    let mut list = vec![0u8; 48];
    list[0..4].copy_from_slice(b"ltma");
    list[4..8].copy_from_slice(&48u32.to_le_bytes());
    list[8..12].copy_from_slice(&1u32.to_le_bytes());
    list.extend_from_slice(&item);
    wrap_hsma(1, &list)
}

fn seed_playlist_section() -> Vec<u8> {
    let name = build_utf16le_boma(0x00C8, "Rush Favorites");
    let opts = build_boma_bytes(0x00CA, &[0; 4], &[0u8; 112]);
    let slst = build_slst_bytes(
        0,
        0,
        0,
        &[build_slst_rule_bytes(
            0x04,
            0x0100_0001,
            0,
            1,
            0,
            b"\x00R\x00u\x00s\x00h",
        )],
    );
    let rules = build_boma_bytes(0x00CB, &[0; 4], &slst);
    let mut ipfa = vec![0u8; 68];
    ipfa[0..4].copy_from_slice(b"ipfa");
    ipfa[4..8].copy_from_slice(&68u32.to_le_bytes());
    ipfa[20..28].copy_from_slice(&0xCC00_0000_0000_0001u64.to_le_bytes());
    let track_ref = build_boma_bytes(0x00CE, &[0; 4], &ipfa);
    let total = 372 + name.len() + opts.len() + rules.len() + track_ref.len();
    let mut item = vec![0u8; 372];
    item[0..4].copy_from_slice(b"lpma");
    item[4..8].copy_from_slice(&372u32.to_le_bytes());
    item[8..12].copy_from_slice(&u32::try_from(total).unwrap().to_le_bytes());
    item[12..16].copy_from_slice(&4u32.to_le_bytes());
    item[16..20].copy_from_slice(&1u32.to_le_bytes());
    item[30..38].copy_from_slice(&0xDD00_0000_0000_0001u64.to_le_bytes());
    item.extend_from_slice(&name);
    item.extend_from_slice(&opts);
    item.extend_from_slice(&rules);
    item.extend_from_slice(&track_ref);
    let mut list = vec![0u8; 48];
    list[0..4].copy_from_slice(b"lPma");
    list[4..8].copy_from_slice(&48u32.to_le_bytes());
    list[8..12].copy_from_slice(&1u32.to_le_bytes());
    list.extend_from_slice(&item);
    wrap_hsma(2, &list)
}

fn build_seed_rush_musicdb() -> &'static (Vec<u8>, Vec<u8>) {
    static SEED: OnceLock<(Vec<u8>, Vec<u8>)> = OnceLock::new();
    SEED.get_or_init(|| {
        let body: Vec<u8> = [
            seed_master_section(),
            seed_album_section(),
            seed_artist_section(),
            seed_track_section(),
            seed_playlist_section(),
        ]
        .concat();

        let total_file_size = 160u32 + u32::try_from(body.len()).unwrap();
        let mut raw = vec![0u8; 160];
        raw[0..4].copy_from_slice(b"hfma");
        raw[4..8].copy_from_slice(&160u32.to_le_bytes());
        raw[8..12].copy_from_slice(&total_file_size.to_le_bytes());
        raw[12..14].copy_from_slice(&23u16.to_le_bytes());
        raw[14..16].copy_from_slice(&1u16.to_le_bytes());
        raw[16..25].copy_from_slice(b"1.7.0.156");
        raw[48..56].copy_from_slice(&0x1111_2222_3333_4444u64.to_le_bytes());
        raw[56..60].copy_from_slice(&5u32.to_le_bytes());
        raw[76..80].copy_from_slice(&1u32.to_le_bytes());
        raw[84..88].copy_from_slice(&total_file_size.to_le_bytes());
        raw.extend_from_slice(&body);

        let enc =
            compress_and_encrypt_bytes(&raw, DEFAULT_MUSICDB_KEY).expect("encrypt seed musicdb");
        (raw, enc)
    })
}

#[derive(Debug, Clone)]
enum Mutation {
    Overwrite { offset: usize, bytes: Vec<u8> },
    BitFlip { offset: usize, mask: u8 },
    Truncate { len: usize },
    Insert { offset: usize, bytes: Vec<u8> },
}

fn mutation_strategy() -> impl Strategy<Value = Mutation> {
    prop_oneof![
        (0usize..4096, vec(any::<u8>(), 1..=8))
            .prop_map(|(offset, bytes)| Mutation::Overwrite { offset, bytes }),
        (0usize..4096, 1u8..=255).prop_map(|(offset, mask)| Mutation::BitFlip { offset, mask }),
        (0usize..4096).prop_map(|len| Mutation::Truncate { len }),
        (0usize..4096, vec(any::<u8>(), 1..=16))
            .prop_map(|(offset, bytes)| Mutation::Insert { offset, bytes }),
    ]
}

fn apply_mutations(seed: &[u8], ops: &[Mutation]) -> Vec<u8> {
    let mut buf = seed.to_vec();
    for op in ops {
        match op {
            Mutation::Overwrite { offset, bytes } => {
                if !buf.is_empty() {
                    let start = offset % buf.len();
                    for (slot, &b) in buf[start..].iter_mut().zip(bytes) {
                        *slot = b;
                    }
                }
            }
            Mutation::BitFlip { offset, mask } => {
                if !buf.is_empty() {
                    let idx = offset % buf.len();
                    buf[idx] ^= mask;
                }
            }
            Mutation::Truncate { len } => {
                if !buf.is_empty() {
                    buf.truncate(len % buf.len());
                }
            }
            Mutation::Insert { offset, bytes } => {
                let idx = if buf.is_empty() {
                    0
                } else {
                    offset % buf.len()
                };
                buf.splice(idx..idx, bytes.iter().copied());
            }
        }
    }
    buf
}

#[test]
fn seed_rush_musicdb_is_valid_and_lossless() {
    let (raw_bytes, enc_bytes) = build_seed_rush_musicdb();
    let raw = RawLibraryFile::from_raw_bytes(raw_bytes).expect("parse seed raw");
    assert!(raw.validate_framing().is_empty(), "seed framing must be clean");
    assert_eq!(raw.to_raw_bytes().unwrap(), *raw_bytes);

    let from_enc = RawLibraryFile::from_encrypted_bytes(enc_bytes).expect("parse seed encrypted");
    assert_eq!(from_enc.sections, raw.sections);
    assert_eq!(from_enc.trailing_bytes, raw.trailing_bytes);
    assert_eq!(from_enc.validate_framing(), Vec::new());

    let lib = Library::from(raw);
    assert_eq!(lib.albums.len(), 1);
    assert_eq!(lib.artists.len(), 1);
    assert_eq!(lib.tracks.len(), 1);
    assert_eq!(lib.playlists.len(), 1);
    assert_eq!(lib.tracks[0].cloud_album_id.as_deref(), Some("l.rush-mp"));
    assert_eq!(lib.tracks[0].book_path.as_deref(), Some("/Users/rush/Tom.m4a"));
    assert!(lib.playlists[0].smart_playlist.is_some());
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn mutated_valid_musicdb_never_panics_and_parses_roundtrip(
        raw_ops in vec(mutation_strategy(), 1..=6),
        enc_ops in vec(mutation_strategy(), 1..=4),
        sync_file_size in any::<bool>(),
    ) {
        let (seed_raw, seed_enc) = build_seed_rush_musicdb();

        let mut mutated_raw = apply_mutations(seed_raw, &raw_ops);
        if sync_file_size && mutated_raw.len() >= 12 {
            let len_u32 = u32::try_from(mutated_raw.len()).unwrap_or(u32::MAX);
            mutated_raw[8..12].copy_from_slice(&len_u32.to_le_bytes());
        }
        if let Ok(raw) = RawLibraryFile::from_raw_bytes(&mutated_raw) {
            let out = raw.to_raw_bytes().unwrap();
            prop_assert_eq!(&out, &mutated_raw);
            let _ = raw.validate_framing();
            let _ = Library::from(raw);
        }

        let mutated_enc = apply_mutations(seed_enc, &enc_ops);
        let _ = decrypt_and_decompress_bytes(&mutated_enc, DEFAULT_MUSICDB_KEY);
        if let Ok(raw) = RawLibraryFile::from_encrypted_bytes(&mutated_enc) {
            let _ = raw.validate_framing();
            let _ = Library::from(raw);
        }
        let _ = Library::from_bytes(&mutated_enc);
    }
}
