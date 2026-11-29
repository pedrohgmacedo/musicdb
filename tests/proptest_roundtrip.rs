//! Property-based round-trip and adversarial parser tests using `proptest`.
//!
//! Verifies both of `musicdb`'s core invariants across randomly generated valid frames and
//! arbitrary/malformed byte slices:
//! 1. Untrusted input never panics, aborts, or triggers unbounded allocations.
//! 2. Any frame or file that parses successfully round-trips byte-for-byte losslessly.

use std::io::Cursor;

use binrw::{BinRead, BinWrite};
use musicdb::sections::{BomaPayload, BomaSection, SlstSection};
use musicdb::{
    AppleTimestamp, DEFAULT_MUSICDB_KEY, Library, PersistentId, RawLibraryFile,
    decrypt_and_decompress_bytes,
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
        (
            1u32..500,
            any::<u32>(),
            any::<u32>(),
            any::<u32>(),
            vec(any::<u8>(), 68..=68),
        )
            .prop_map(|(field_id, cmp, u44, u48, args)| {
                build_slst_rule_bytes(field_id, cmp | 0x0200_0000, 0, u44, u48, &args)
            }),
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

        if !(86_400..=u32::MAX - 86_400).contains(&raw) {
            prop_assert_eq!(ts.to_utc(), None);
            prop_assert_eq!(ts.to_utc_with_offset(tz_offset), None);
            prop_assert_eq!(ts.to_utc_release_for_year(year), None);
        } else {
            let utc = ts.to_utc().unwrap();
            let shifted = ts.to_utc_with_offset(tz_offset).unwrap();
            prop_assert_eq!(utc.as_second() - shifted.as_second(), i64::from(tz_offset));

            let rel = ts.to_utc_release_for_year(year).unwrap();
            if !(1..1904).contains(&year) {
                prop_assert_eq!(rel, utc);
            }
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
