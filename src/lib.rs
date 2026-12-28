#![cfg_attr(docsrs, feature(doc_cfg))]
#![doc = include_str!("../README.md")]

pub mod crypto;
pub mod error;
#[cfg(feature = "json")]
pub mod export;
/// High-level domain model for Apple Music libraries (`Library`, `Track`, `Album`, `Artist`, `Playlist`).
pub mod model;
pub mod sections;
#[cfg(feature = "sqlite")]
pub mod sqlite;
pub mod xml;

pub(crate) fn temp_sibling_path(
    target: &std::path::Path,
    default_name: &str,
) -> std::path::PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);
    let parent = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| std::path::Path::new("."));
    let file_name = target.file_name().and_then(|s| s.to_str()).unwrap_or(default_name);
    let pid = std::process::id();
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    parent.join(format!(".{file_name}.{pid}.{seq}.tmp"))
}

pub use crypto::{
    DEFAULT_MUSICDB_KEY, compress_and_encrypt_bytes, decrypt_and_decompress_bytes, load_raw_musicdb,
};
pub use error::{MusicDbError, Result};
#[cfg(feature = "json")]
pub use export::{EXPORT_SCHEMA_VERSION, LibraryExport};
pub use model::{
    Album, Artist, ArtworkCacheInfo, ArtworkImageFormat, AudioTraits, CatalogAlbumType,
    CloudDeletionKind, CloudLibraryState, CloudStatus, ContentRating, DistinguishedPlaylistKind,
    DownloadedStatus, EmbeddedArtworkKind, EqualizerPreset, IntoPersistentId, Library,
    LibraryDomain, LibraryMetadata, MediaKind, MediaKindFlags, ParsePersistentIdError,
    PendingCloudDeletion, PersistentId, Playlist, PlaylistKind, PlaylistShareMode,
    PlaylistViewPreferences, RelativeTimeUnit, SmartCondition, SmartConjunction, SmartField,
    SmartLimitUnit, SmartLocationKind, SmartOperator, SmartOperatorFlags, SmartPlaylistConfig,
    SmartPlaylistLimit, SmartRuleGroup, SmartRuleNode, SmartRuleValue, SmartSelectionMethod,
    SocialProfile, SortMode, SortModeFlags, SuggestionFlag, SuggestionFlags, Track, TrackDrmInfo,
    TrackGaplessInfo, TrackLocation, TrackLocationSource, TrackPathKind, TrackSortModes,
    TrackVideoInfo, discover_default_library_path, discover_default_tv_library_path,
};
pub use sections::{AppleTimestamp, RawLibraryFile, SectionKind};
pub use xml::{ItunesXmlLocationRewrite, ItunesXmlOptions};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sections::*;

    fn make_utf16le_boma(subtype: u32, text: &str) -> BomaSection {
        let raw_string_bytes: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let string_byte_len = u32::try_from(raw_string_bytes.len()).unwrap();
        let total_size = 20 + 16 + string_byte_len;
        BomaSection {
            header_size: 20,
            total_size,
            subtype,
            unk_16_end: Unknown(TailBytes::from([0; 4])),
            payload: BomaPayload::StringSection(BomaStringSection {
                encoding: 1,
                string_byte_len,
                parent_subtype_counter: 1,
                unk_12: Unknown(0),
                raw_string_bytes,
            }),
        }
    }

    fn wrap_hsma(section_kind: u32, child: HsmaChild) -> HsmaSection {
        let mut cur = std::io::Cursor::new(Vec::new());
        let dummy = HsmaSection {
            header: HsmaHeader {
                header_size: 56,
                total_size: 0,
                section_kind,
                total_size_64: 0,
                unk_24_end: Unknown(vec![0; 32]),
            },
            child,
        };
        binrw::BinWrite::write_le(&dummy, &mut cur).unwrap();
        let total_bytes = cur.into_inner().len() as u64;
        HsmaSection {
            header: HsmaHeader {
                header_size: 56,
                total_size: 0,
                section_kind,
                total_size_64: total_bytes,
                unk_24_end: Unknown(vec![0; 32]),
            },
            child: dummy.child,
        }
    }

    #[test]
    fn test_apple_timestamp_and_persistent_id() {
        assert_eq!(AppleTimestamp::new(0).to_utc(), None);
        assert_eq!(AppleTimestamp::new(86_399).to_utc(), None);
        assert_eq!(
            AppleTimestamp::new(86_400).to_utc().unwrap().to_string(),
            "1904-01-02T00:00:00Z"
        );
        assert!(AppleTimestamp::new(u32::MAX - 86_400).to_utc().is_some());
        assert_eq!(AppleTimestamp::new(u32::MAX).to_utc(), None);
        assert_eq!(AppleTimestamp::new(0u32.wrapping_sub(3600)).to_utc(), None);
        // AppleTimestamp::UNIX_EPOCH_OFFSET (2_082_844_800) is 1970-01-01T00:00:00Z in Apple HFS+ epoch (1904-01-01)
        let epoch_raw = u32::try_from(AppleTimestamp::UNIX_EPOCH_OFFSET).unwrap();
        let epoch = AppleTimestamp::new(epoch_raw).to_utc().unwrap();
        assert_eq!(epoch.as_second(), 0);
        assert_eq!(PersistentId::new(0x0123_4567_89AB_CDEF).to_string(), "0123456789ABCDEF");
    }

    #[test]
    fn test_equalizer_preset_decoding() {
        let rock = EqualizerPreset::from("#!#116#!#");
        assert_eq!(rock.preset_id, Some(116));
        assert_eq!(rock.name, "Rock");

        let acoustic = EqualizerPreset::from(String::from("#!#100#!#"));
        assert_eq!(acoustic.preset_id, Some(100));
        assert_eq!(acoustic.name, "Acoustic");

        let custom = EqualizerPreset::from("My Custom EQ");
        assert_eq!(custom.preset_id, None);
        assert_eq!(custom.name, "My Custom EQ");
    }

    #[test]
    fn test_audio_traits_and_catalog_enums() {
        let traits = AudioTraits::from_bits_retain(0x3D);
        assert!(traits.contains(AudioTraits::DOLBY_ATMOS));
        assert!(traits.contains(AudioTraits::HI_RES_LOSSLESS));
        assert!(traits.contains(AudioTraits::LOSSLESS));
        assert!(traits.contains(AudioTraits::LOSSY_STEREO));
        assert!(traits.contains(AudioTraits::SPATIAL_AUDIO));
        assert!(!traits.contains(AudioTraits::DOLBY_AUDIO));
        assert_eq!(
            traits.to_string(),
            "DolbyAtmos, HiResLossless, Lossless, LossyStereo, SpatialAudio"
        );
        assert_eq!(AudioTraits::empty().to_string(), "None");

        assert_eq!(CatalogAlbumType::from(0), CatalogAlbumType::None);
        assert_eq!(CatalogAlbumType::from(1), CatalogAlbumType::StandardAlbum);
        assert_eq!(CatalogAlbumType::from(3), CatalogAlbumType::BonusEdition);
        assert_eq!(CatalogAlbumType::from(4), CatalogAlbumType::Ep);
        assert_eq!(CatalogAlbumType::from(5), CatalogAlbumType::Single);
        assert_eq!(CatalogAlbumType::from(99), CatalogAlbumType::Unknown(99));
        assert_eq!(CatalogAlbumType::BonusEdition.raw(), 3);
        assert_eq!(CatalogAlbumType::BonusEdition.to_string(), "BonusEdition");

        assert_eq!(CloudDeletionKind::from(0), CloudDeletionKind::FullLibraryDeletion);
        assert_eq!(CloudDeletionKind::from(2), CloudDeletionKind::KeepPlaylistOnly);
        assert_eq!(CloudDeletionKind::from(7), CloudDeletionKind::Unknown(7));
        assert_eq!(CloudDeletionKind::KeepPlaylistOnly.raw(), 2);

        assert_eq!(CloudLibraryState::from(0), CloudLibraryState::NeverSynced);
        assert_eq!(CloudLibraryState::from(1), CloudLibraryState::Enabled);
        assert_eq!(CloudLibraryState::from(2), CloudLibraryState::Disabled);
        assert_eq!(CloudLibraryState::from(9), CloudLibraryState::Unknown(9));
        assert_eq!(CloudLibraryState::NeverSynced.raw(), 0);
        assert_eq!(CloudLibraryState::Enabled.raw(), 1);
        assert_eq!(CloudLibraryState::Disabled.raw(), 2);
        assert_eq!(CloudLibraryState::Unknown(9).raw(), 9);
        assert_eq!(CloudLibraryState::Disabled.to_string(), "Disabled");
        assert_eq!(CloudLibraryState::Unknown(9).to_string(), "Unknown(9)");

        assert_eq!(DownloadedStatus::from(5), DownloadedStatus::NoLongerAvailable);
        assert_eq!(DownloadedStatus::NoLongerAvailable.raw(), 5);
        assert_eq!(DownloadedStatus::NoLongerAvailable.to_string(), "NoLongerAvailable");
    }

    #[test]
    fn test_suggestion_flag_and_smart_mappings() {
        assert_eq!(SuggestionFlag::from(0x0000), SuggestionFlag::Neutral);
        assert_eq!(SuggestionFlag::from(0x0001), SuggestionFlag::None);
        assert_eq!(SuggestionFlag::from(0x0002), SuggestionFlag::Favorite);
        assert_eq!(SuggestionFlag::from(0x0003), SuggestionFlag::SuggestLess);
        assert_eq!(SuggestionFlag::from(0x0101), SuggestionFlag::None);
        assert_eq!(SuggestionFlag::from(0x0102), SuggestionFlag::Favorite);
        assert_eq!(SuggestionFlag::from(0x0103), SuggestionFlag::SuggestLess);
        assert!(SuggestionFlag::is_locally_modified(0x0101));
        assert!(SuggestionFlag::is_locally_modified(0x0102));
        assert!(!SuggestionFlag::is_locally_modified(0x0002));

        assert_eq!(CloudStatus::from(5), CloudStatus::Removed);
        assert_eq!(CloudStatus::Removed.raw(), 5);
        assert_eq!(CloudStatus::Removed.to_string(), "Removed");
        assert_eq!(CloudStatus::from(6), CloudStatus::Error);
        assert_eq!(CloudStatus::Error.raw(), 6);
        assert_eq!(CloudStatus::Error.to_string(), "Error");

        assert_eq!(SmartField::from(0x9F), SmartField::Work);
        assert_eq!(SmartField::from(0x5A), SmartField::AlbumRating);
        assert_eq!(SmartOperator::from(0x0000_0400), SmartOperator::Is);
        assert_eq!(SmartOperator::from(0x0200_0400), SmartOperator::IsNot);

        let mk_flags = MediaKind::flags(0x0010_0021);
        assert!(mk_flags.contains(MediaKindFlags::MUSIC));
        assert!(mk_flags.contains(MediaKindFlags::MUSIC_VIDEO));
        assert!(mk_flags.contains(MediaKindFlags::VOICE_MEMO));
        assert_eq!(MediaKind::from(0x0000_0042), MediaKind::MovieOrTvShow);

        let op_flags = SmartOperator::flags(0x0300_0002);
        assert!(op_flags.contains(SmartOperatorFlags::CONTAINS));
        assert!(op_flags.contains(SmartOperatorFlags::STRING_MODE));
        assert!(op_flags.contains(SmartOperatorFlags::NEGATE));

        assert_eq!(SortMode::from(0x80), SortMode::AutoGenerated);
        assert_eq!(SortMode::from(0x81), SortMode::AutoGenerated);
        assert_eq!(SortMode::from(0x01), SortMode::CustomUserOverride);
        assert_eq!(SortMode::from(0x03), SortMode::CustomUserOverride);
        assert!(SortMode::flags(0x81).contains(SortModeFlags::AUTO_GENERATED));
        assert!(SortMode::flags(0x81).contains(SortModeFlags::HAS_SORT_STRING));
    }

    #[expect(
        clippy::too_many_lines,
        reason = "synthetic binary fixture builder covering all section types"
    )]
    #[test]
    fn test_synthetic_musicdb_roundtrip_and_sqlite_export() {
        let mut version_bytes = [0u8; 32];
        version_bytes[..9].copy_from_slice(b"1.7.0.156");
        let outer_header = HfmaHeader {
            header_size: 160,
            file_size: 0,
            major_version: 23,
            minor_version: 1,
            version_bytes,
            library_persistent_id: 0xABCD_0123_4567_89EF,
            hsma_count: 6,
            unk_60: Unknown(20),
            unk_64_flags: Unknown([2, 1, 1, 0]),
            track_count: 1,
            playlist_count: 1,
            album_count: 1,
            artist_count: 1,
            max_crypt_size: 102_400,
            timezone_offset_seconds: -10_800,
            apple_store_account_id: 0,
            date_modified: AppleTimestamp::new(3_800_000_000),
            library_domain: 1,
            itunes_library_persistent_id: 0xABCD_0123_4567_89EF,
            unk_116: Unknown([0x64, 0, 0, 0]),
            revision_hash: 0x1122_3344_5566_7788,
            file_size_mirror: 0,
            unk_132_160: Unknown([0; 28]),
            extra_bytes: Unknown(Vec::new()),
        };

        let mut inner_hfma = outer_header.clone();
        inner_hfma.track_count = 0;
        inner_hfma.playlist_count = 0;
        inner_hfma.album_count = 0;
        inner_hfma.artist_count = 0;
        inner_hfma.max_crypt_size = 0;

        let album_title_boma = make_utf16le_boma(0x012C, "Moving Pictures");
        let album_catalog_genre_boma = make_utf16le_boma(0x0136, "Hard Rock");
        let mut motion_dict = plist::Dictionary::new();
        motion_dict.insert(
            "motion-artwork-url".to_string(),
            plist::Value::String("https://example.invalid/rush/moving-pictures.m3u8".to_string()),
        );
        motion_dict.insert(
            "motion-preview-frame-url".to_string(),
            plist::Value::String("https://example.invalid/rush/moving-pictures.png".to_string()),
        );
        motion_dict.insert(
            "motion-artwork-token".to_string(),
            plist::Value::String("rush-mp-40th".to_string()),
        );
        let mut motion_plist_bytes = Vec::new();
        plist::Value::Dictionary(motion_dict)
            .to_writer_binary(&mut motion_plist_bytes)
            .expect("encode synthetic motion bplist00");
        let motion_boma = BomaSection {
            header_size: 20,
            total_size: 20 + u32::try_from(motion_plist_bytes.len()).unwrap(),
            subtype: 0x0135,
            unk_16_end: Unknown(TailBytes::from([0; 4])),
            payload: BomaPayload::BinaryPlist {
                raw_bytes: motion_plist_bytes,
            },
        };
        let album_bomas = vec![album_title_boma, motion_boma, album_catalog_genre_boma];
        let album_boma_bytes: u32 = album_bomas.iter().map(|b| b.total_size).sum();
        let album_item = AlbumItem {
            header: AlbumItemHeader {
                header_size: 140,
                total_size: 140 + album_boma_bytes,
                boma_count: u32::try_from(album_bomas.len()).unwrap(),
                album_persistent_id: 0xAA00_0000_0000_0001,
                unk_24: Unknown(2),
                is_compilation: 0,
                playlist_only: 0,
                unk_27: Unknown(1),
                library_domain: 1,
                first_track_persistent_id: 0xDD00_0000_0000_0004,
                star_rating: 80,
                star_rating_inheritance: 1,
                suggestion_flag: 2,
                season_number: 0,
                unk_48_64: Unknown([0; 16]),
                album_persistent_id_2: 0xAA00_0000_0000_0001,
                unk_72_85: Unknown([0; 13]),
                catalog_genre_flag: 2,
                unk_86_96: Unknown([0; 10]),
                date_suggestion_flag_modified: AppleTimestamp::new(3_800_000_000),
                date_last_played: AppleTimestamp::new(3_800_000_000),
                apple_music_store_album_id: Some(1_440_000_001),
                apple_music_store_album_id_2: Some(1_440_000_001),
                date_cloud_synced: Some(AppleTimestamp::new(3_800_000_000)),
                date_released: Some(AppleTimestamp::new(3_700_000_000)),
                unk_128_136: Some(Unknown([0; 8])),
                catalog_album_type: Some(3),
                unk_tail: Unknown(Vec::new()),
            },
            bomas: album_bomas,
        };
        let album_list = AlbumListSection {
            header: AlbumListHeader {
                header_size: 48,
                album_count: 1,
                unk_12_end: Unknown(vec![0; 36]),
            },
            albums: vec![album_item],
        };

        let artist_boma = make_utf16le_boma(0x0190, "Rush");
        let artist_item = ArtistItem {
            header: ArtistItemHeader {
                header_size: 132,
                total_size: 132 + artist_boma.total_size,
                boma_count: 1,
                artist_persistent_id: 0xBB00_0000_0000_0002,
                unk_24: Unknown(2),
                playlist_only: 0,
                unk_26_28: Unknown([0; 2]),
                library_domain: 1,
                unk_32_52: Unknown([0; 20]),
                apple_music_store_artist_id: 900_001,
                date_suggestion_flag_modified: AppleTimestamp::new(0),
                artwork_uuid: [0x11; 16],
                artist_persistent_id_2: 0xBB00_0000_0000_0002,
                unk_88_96: Unknown([0; 8]),
                artwork_source_kind: 45,
                artwork_cache_state: 5,
                suggestion_flag: 2,
                unk_103: Unknown(1),
                artwork_size_kind: 1,
                artwork_image_format: 1,
                apple_music_store_artist_id_2: 900_001,
                date_cloud_synced: Some(AppleTimestamp::new(3_800_000_000)),
                unk_tail: Unknown(TailBytes::from([0; 8])),
            },
            bomas: vec![artist_boma],
        };
        let artist_list = ArtistListSection {
            header: ArtistListHeader {
                header_size: 100,
                artist_count: 1,
                unk_12_end: Unknown(vec![0; 88]),
            },
            artists: vec![artist_item],
        };

        let num_local = TrackNumerics {
            global_counter: 10,
            subrecord_kind: 1,
            track_data_id: 0x9000_0001,
            unk_16: Unknown::new(1),
            is_cloud_unavailable: 0,
            unk_21_24: Unknown::new([1, 1, 0]),
            unk_24_27: Unknown::new([0; 3]),
            is_vbr: 0,
            unk_28_32: Unknown::new(1),
            is_itunes_matched: [0, 0],
            is_apple_music_catalog: 0,
            unk_35: Unknown::new(0),
            is_apple_digital_master: 1,
            unk_37_39: Unknown::new([0; 2]),
            is_available_in_catalog: 1,
            is_local_mp3: 0,
            is_local_video: 0,
            unk_42_54: Unknown::new([0; 12]),
            asset_container_kind: 0,
            unk_55_59: Unknown::new([0; 4]),
            catalog_lyrics_state: 0,
            sample_rate: 44100.0,
            file_type_fourcc: 0x4D34_4120, // "M4A "
            unk_68_file_type: Unknown::new(0),
            file_folder_count: 5,
            library_folder_count: 1,
            artwork_count: 1,
            container_format_kind: 51,
            has_embedded_artwork: -1,
            audio_channel_count: 2,
            artwork_total_size_bytes: 120_000,
            bit_rate: 256,
            date_added: AppleTimestamp::new(3_800_000_000),
            unk_96_100: Unknown::new(0),
            drm_platform: 1,
            drm_version_restrictions: 0x0701_0100,
            gapless_encoder_delay: 2112,
            gapless_encoder_padding: 576,
            unk_116_cloud_timestamp: Unknown::new(0),
            gapless_playback_flags: 1,
            custom_lyrics_hash: 0,
            date_modified: AppleTimestamp::new(3_800_000_000),
            normalization: 1500,
            date_purchased: AppleTimestamp::new(0),
            date_released: AppleTimestamp::new(3_700_000_000),
            cloud_codec_kind: 0,
            codec_fourcc: 0,
            unk_152: Unknown::new(0),
            duration_ms: 245_000,
            apple_music_store_album_id: 0,
            apple_music_store_artist_id: 0,
            unk_176_200: Unknown::new([0; 24]),
            apple_store_account_id: 0,
            apple_music_store_album_artist_id: 0,
            unk_216_248: Unknown::new([0; 32]),
            drm_account_id: 0,
            gapless_total_samples: 10_804_500,
            store_genre_id: 21,
            unk_268_272: Unknown::new(0),
            gapless_last_eight_frames_offset: 0,
            purchaser_account_id: 0,
            cloud_saga_id_1: 0,
            file_size: 8_123_456,
            unk_300: Unknown::new(0),
            store_track_adam_id: 0,
            storefront_id: 143_441,
            unk_316_320: Unknown::new(0),
            store_track_adam_id_2: 0,
            cloud_saga_id_2: 0,
            downloaded_audio_traits: AudioTraits::DOLBY_ATMOS.bits()
                | AudioTraits::SPATIAL_AUDIO.bits(),
            store_track_adam_id_3: 0,
            store_track_adam_id_4: 0,
            date_cloud_synced: AppleTimestamp::new(2),
            unk_360: Unknown::new(0),
            unk_tail: Unknown::new(TailBytes::new()),
        };
        let mut num_cloud = num_local.clone();
        num_cloud.global_counter = 11;
        num_cloud.subrecord_kind = 3;
        num_cloud.track_data_id = 0x9000_0002;
        num_cloud.unk_28_32 = Unknown::new(0);
        num_cloud.audio_channel_count = 0;
        num_cloud.is_apple_music_catalog = 1;
        num_cloud.asset_container_kind = 2;
        num_cloud.catalog_lyrics_state = 1;
        num_cloud.cloud_codec_kind = 2;
        num_cloud.codec_fourcc = 0x6D70_3461; // "mp4a"
        num_cloud.date_cloud_synced = AppleTimestamp::new(3_800_000_000);

        let track_bomas = vec![
            BomaSection {
                header_size: 20,
                total_size: 20 + 364,
                subtype: 0x0001,
                unk_16_end: Unknown::new(TailBytes::from([0; 4])),
                payload: BomaPayload::TrackNumerics(Box::new(num_local)),
            },
            BomaSection {
                header_size: 20,
                total_size: 20 + 364,
                subtype: 0x0001,
                unk_16_end: Unknown::new(TailBytes::from([0; 4])),
                payload: BomaPayload::TrackNumerics(Box::new(num_cloud)),
            },
            BomaSection {
                header_size: 20,
                total_size: 20 + 52,
                subtype: 0x0017,
                unk_16_end: Unknown::new(TailBytes::from([0; 4])),
                payload: BomaPayload::TrackPlaysSkips(TrackPlaysSkips {
                    track_persistent_id: 0xDD00_0000_0000_0004,
                    date_last_played: AppleTimestamp::new(3_800_000_000),
                    play_count: 12,
                    true_play_count: 15,
                    date_has_been_played_modified: AppleTimestamp::new(3_790_000_000),
                    playback_bookmark_ms: 0,
                    date_last_skipped: AppleTimestamp::new(0),
                    skip_count: 1,
                    true_skip_count: 1,
                    unk_40: Unknown::new(0),
                    unk_44_52: Unknown::new([0; 8]),
                    unk_tail: Unknown::new(TailBytes::new()),
                }),
            },
            make_utf16le_boma(0x0002, "Tom Sawyer"),
            make_utf16le_boma(0x0003, "Moving Pictures"),
            make_utf16le_boma(0x0004, "Rush"),
            make_utf16le_boma(0x0005, "Progressive Rock"),
            make_utf16le_boma(0x0007, "#!#116#!#"),
        ];
        let itma_boma_bytes: u32 = track_bomas.iter().map(|b| b.total_size).sum();
        let track_item = TrackItem {
            header: TrackItemHeader {
                header_size: 376,
                total_size: 376 + itma_boma_bytes,
                boma_count: u32::try_from(track_bomas.len()).unwrap(),
                track_persistent_id: 0xDD00_0000_0000_0004,
                global_counter: 9,
                unk_28_30: Unknown::new([0; 2]),
                checkbox_skip_when_shuffling: 0,
                has_been_played: 1,
                unk_32: Unknown::new(0),
                is_cloud_synced: 1,
                unk_34_38: Unknown::new([0, 1, 0, 0]),
                checkbox_album_is_compilation: 0,
                playlist_only: 0,
                unk_40_42: Unknown::new([0; 2]),
                checkbox_disabled: 0,
                unk_43: Unknown::new(0),
                has_pending_cloud_lyrics_upload: 0,
                unk_45: Unknown::new(0),
                has_unsynced_local_changes: 0,
                unk_47_49: Unknown::new([0; 2]),
                checkbox_part_of_gapless_album: 1,
                checkbox_remember_playback_position: 0,
                checkbox_show_composer_in_all_views: 0,
                checkbox_use_work_and_movement: 0,
                has_extended_text_metadata: 0,
                has_asset_info_plist: 1,
                has_playback_or_bounds_activity: 1,
                unk_56: Unknown::new(0),
                downloaded_status: 1,
                cloud_status: 8,
                content_rating: 0,
                unk_60_62: Unknown::new([0; 2]),
                suggestion_flag: 0x0102,
                store_media_kind: 1,
                star_rating: 100,
                auto_sort_flags: [0x81, 0x80, 0x03, 0, 0, 0x80],
                unk_72_82: Unknown::new([0; 10]),
                bpm: 120,
                disc_number: 1,
                movement_total: 0,
                movement_number: 0,
                disc_total: 1,
                volume_adjustment: 0,
                purchased_album_group: 0,
                unk_100_108: Unknown::new([0; 8]),
                media_kind: 1,
                library_domain: 1,
                track_total: 8,
                unk_118_144: Unknown::new([0; 26]),
                season_number: 0,
                playback_start_ms: 0,
                playback_stop_ms: 245_000,
                unk_156: Unknown::new(0),
                track_number: 1,
                unk_162_168: Unknown::new([0; 6]),
                year: 2026,
                album_persistent_id: 0xAA00_0000_0000_0001,
                artist_persistent_id: 0xBB00_0000_0000_0002,
                apple_music_store_artist_id: 900_001,
                unk_192_220: Unknown::new([0; 28]),
                cloud_saga_id_1: 0,
                itunes_store_matched_id: 0,
                cloud_saga_id: 0,
                apple_store_account_id: 0,
                unk_252_254: Unknown::new(0),
                cloud_sync_state: 2,
                has_pending_cloud_lyrics: 0,
                artwork_uuid: [0x22; 16],
                track_persistent_id_2: 0xDD00_0000_0000_0004,
                title_sort_order: 1000,
                album_sort_order: 1000,
                artist_sort_order: 1000,
                genre_sort_order: 1000,
                composer_sort_order: 1000,
                album_artist_sort_order: 1000,
                album_artist_or_artist_sort_order: 1000,
                artwork_source_kind: 12,
                unk_312_320: Unknown::new(0),
                cloud_saga_id_2: 0,
                artwork_cache_state: 8,
                unk_329_331: Unknown::new([0; 2]),
                audio_traits: u8::try_from(
                    AudioTraits::HI_RES_LOSSLESS.bits()
                        | AudioTraits::LOSSLESS.bits()
                        | AudioTraits::LOSSY_STEREO.bits(),
                )
                .unwrap(),
                unk_332: Unknown::new(0),
                date_suggestion_flag_modified: AppleTimestamp::new(3_800_000_000),
                episode_number: 0.0,
                artwork_size_kind: 1,
                artwork_image_format: 1,
                date_cloud_synced: AppleTimestamp::new(3_800_000_000),
                unk_356_376: Unknown::new([0; 20]),
                extra_bytes: Unknown::new(Vec::new()),
            },
            bomas: track_bomas,
        };
        let track_list = TrackListSection {
            header: TrackListHeader {
                header_size: 92,
                track_count: 1,
                unk_12_end: Unknown::new(vec![0; 80]),
            },
            tracks: vec![track_item],
        };

        let cloud_deletions = CloudDeletionListSection {
            header: CloudDeletionListHeader {
                header_size: 92,
                item_count: 2,
                unk_12_end: Unknown::new(vec![0; 80]),
            },
            items: vec![
                CloudDeletionItem {
                    section_size: 40,
                    cloud_saga_id: 198_102_112,
                    deletion_kind: 0,
                    unk_17: Unknown::new(2),
                    unk_18_20: Unknown::new([0; 2]),
                    unk_20: Unknown::new(1),
                    unk_24_end: Unknown::new(vec![0; 16]),
                },
                CloudDeletionItem {
                    section_size: 40,
                    cloud_saga_id: 198_102_113,
                    deletion_kind: 2,
                    unk_17: Unknown::new(2),
                    unk_18_20: Unknown::new([0; 2]),
                    unk_20: Unknown::new(1),
                    unk_24_end: Unknown::new(vec![0; 16]),
                },
            ],
        };

        let plma_bomas = vec![
            make_utf16le_boma(0x01F4, "2112aabbccddeeff0011223344556677"),
            BomaSection {
                header_size: 20,
                total_size: 40,
                subtype: 0x01F6,
                unk_16_end: Unknown::new(TailBytes::from([0; 4])),
                payload: BomaPayload::Unknown {
                    raw_bytes: vec![
                        0x01, 0x00, 0x00, 0x08, 0xAA, 0xBB, 0xCC, 0xDD, 0, 0, 0, 0, 0, 0, 0, 0, 0,
                        0, 0, 0x21,
                    ],
                },
            },
            make_utf16le_boma(0x01FE, "1981fedcba9876543210abcdef012345"),
            BomaSection {
                header_size: 20,
                total_size: 64,
                subtype: 0x01FF,
                unk_16_end: Unknown::new(TailBytes::from([0; 4])),
                payload: BomaPayload::Unknown {
                    raw_bytes: vec![0x12; 44],
                },
            },
        ];
        let plma_section = LibraryMasterSection {
            header: LibraryMasterHeader {
                header_size: 194,
                boma_count: u32::try_from(plma_bomas.len()).unwrap(),
                cloud_library_state: 1,
                unk_20: Unknown::new(3_877_000_600),
                apple_store_account_id_1: 2112,
                library_persistent_id: 0xABCD_0123_4567_89EF,
                apple_store_account_id_2: 2112,
                library_persistent_id_2: 0xABCD_0123_4567_89EF,
                apple_store_account_id: 2112,
                date_cloud_purchase_history_modified: 1_613_088_000,
                date_account_lease_expires: AppleTimestamp::new(3_877_000_005),
                unk_160_170: Some(Unknown::new([0; 10])),
                library_domain: Some(1),
                cloud_sync_schema_version: Some(11),
                local_schema_version: Some(8),
                date_cloud_library_lease_expires: Some(AppleTimestamp::new(3_877_000_000)),
                unk_tail: Unknown::new(vec![0; 8]),
                ..Default::default()
            },
            bomas: plma_bomas,
        };

        let raw_file = RawLibraryFile {
            outer_header,
            sections: vec![
                wrap_hsma(3, HsmaChild::InnerHfma(inner_hfma)),
                wrap_hsma(6, HsmaChild::LibraryMaster(plma_section)),
                wrap_hsma(4, HsmaChild::AlbumList(album_list)),
                wrap_hsma(5, HsmaChild::ArtistList(artist_list)),
                wrap_hsma(1, HsmaChild::TrackList(track_list)),
                wrap_hsma(8, HsmaChild::PendingCloudDeletions(cloud_deletions)),
            ],
            trailing_bytes: Unknown::new(Vec::new()),
        };

        // Test full encrypt + compress -> decrypt + decompress -> parse round-trip
        let encrypted_musicdb = raw_file.to_encrypted_bytes().expect("encrypt synthetic");
        let decrypted_raw = decrypt_and_decompress_bytes(&encrypted_musicdb, DEFAULT_MUSICDB_KEY)
            .expect("decrypt synthetic");
        let parsed_raw = RawLibraryFile::from_raw_bytes(&decrypted_raw).expect("parse synthetic");
        assert_eq!(parsed_raw.validate_framing(), Vec::new());
        assert_eq!(
            RawLibraryFile::from_encrypted_bytes(&encrypted_musicdb).expect("from_encrypted_bytes"),
            parsed_raw
        );
        assert_eq!(
            parsed_raw.outer_header.file_size,
            u32::try_from(encrypted_musicdb.len()).unwrap()
        );
        assert_eq!(parsed_raw.outer_header.file_size_mirror, parsed_raw.outer_header.file_size);
        assert_eq!(parsed_raw.to_raw_bytes().unwrap(), decrypted_raw);
        let parsed_plma = parsed_raw
            .sections
            .iter()
            .find_map(|s| match &s.child {
                HsmaChild::LibraryMaster(p) => Some(p),
                _ => None,
            })
            .expect("parsed LibraryMaster section");
        assert_eq!(parsed_plma.header.cloud_library_state, 1);
        assert_eq!(*parsed_plma.header.unk_20, 3_877_000_600);
        assert_eq!(parsed_plma.header.apple_store_account_id_1, 2112);
        assert_eq!(parsed_plma.header.apple_store_account_id_2, 2112);
        assert_eq!(parsed_plma.header.date_cloud_purchase_history_modified, 1_613_088_000);
        assert_eq!(
            parsed_plma.header.date_account_lease_expires,
            AppleTimestamp::new(3_877_000_005)
        );
        assert_eq!(parsed_plma.header.cloud_sync_schema_version, Some(11));
        assert_eq!(parsed_plma.header.local_schema_version, Some(8));
        assert_eq!(
            parsed_plma.header.date_cloud_library_lease_expires,
            Some(AppleTimestamp::new(3_877_000_000))
        );
        let parsed_track = parsed_raw
            .sections
            .iter()
            .find_map(|s| match &s.child {
                HsmaChild::TrackList(tl) => tl.tracks.first(),
                _ => None,
            })
            .expect("parsed TrackItem");
        assert_eq!(parsed_track.header.is_cloud_synced, 1);
        assert_eq!(parsed_track.header.has_asset_info_plist, 1);
        let parsed_local_num = parsed_track
            .bomas
            .iter()
            .find_map(|b| match &b.payload {
                BomaPayload::TrackNumerics(n) if n.subrecord_kind == 1 => Some(n),
                _ => None,
            })
            .expect("parsed local TrackNumerics");
        assert_eq!(parsed_local_num.is_local_video, 0);
        assert_eq!(
            parsed_plma.bomas[0].decode_text().as_deref(),
            Some("2112aabbccddeeff0011223344556677")
        );
        assert_eq!(parsed_plma.bomas[1].subtype, 0x01F6);
        assert!(matches!(
            &parsed_plma.bomas[1].payload,
            BomaPayload::Unknown { raw_bytes } if raw_bytes.len() == 20
        ));
        assert_eq!(
            parsed_plma.bomas[2].decode_text().as_deref(),
            Some("1981fedcba9876543210abcdef012345")
        );
        assert_eq!(parsed_plma.bomas[3].subtype, 0x01FF);
        assert!(matches!(
            &parsed_plma.bomas[3].payload,
            BomaPayload::Unknown { raw_bytes } if raw_bytes.len() == 44
        ));

        // Verify filtered parsing preserves 100% lossless round-trip via HsmaChild::Skipped
        let parsed_filtered = RawLibraryFile::from_raw_bytes_filtered(&decrypted_raw, |kind| {
            kind != SectionKind::TrackList
        })
        .expect("parse synthetic filtered");
        assert!(parsed_filtered.sections.iter().any(|s| matches!(
            s.child,
            HsmaChild::Skipped {
                kind: SectionKind::TrackList,
                ..
            }
        )));
        assert_eq!(parsed_filtered.to_raw_bytes().unwrap(), decrypted_raw);
        assert_eq!(parsed_filtered.to_encrypted_bytes().unwrap(), encrypted_musicdb);
        assert_eq!(
            RawLibraryFile::from_encrypted_bytes_filtered(&encrypted_musicdb, |kind| {
                kind != SectionKind::TrackList
            })
            .expect("from_encrypted_bytes_filtered"),
            parsed_filtered
        );

        let lib = Library::from(&parsed_raw);
        assert_eq!(lib, Library::from(parsed_raw.clone()));
        assert_eq!(Library::from_bytes(&encrypted_musicdb).expect("Library::from_bytes"), lib);
        assert!(Library::from_bytes(b"not a musicdb").is_err());
        assert_eq!(lib.tracks.len(), 1);
        assert_eq!(lib.albums.len(), 1);
        assert_eq!(lib.artists.len(), 1);
        assert_eq!(lib.album_tracks("AA00000000000001").count(), 1);
        assert_eq!(lib.artist_tracks("BB00000000000002").count(), 1);

        let al = &lib.albums[0];
        assert_eq!(al.title.as_deref(), Some("Moving Pictures"));
        assert_eq!(al.catalog_genre.as_deref(), Some("Hard Rock"));
        assert_eq!(al.catalog_album_type, CatalogAlbumType::BonusEdition);
        assert!(!al.playlist_only);
        assert_eq!(al.motion_artwork_token.as_deref(), Some("rush-mp-40th"));
        assert_eq!(
            al.date_last_played,
            AppleTimestamp::new(3_800_000_000).to_utc_with_offset(-10_800)
        );
        assert_eq!(al.date_cloud_synced, AppleTimestamp::new(3_800_000_000).to_utc());

        assert_eq!(lib.metadata.file_size, parsed_raw.outer_header.file_size);
        assert!(lib.metadata.file_size > 0);
        assert_eq!(lib.metadata.active_account_id, None);
        assert_eq!(lib.metadata.cloud_library_account_id, Some(2112));
        assert_eq!(lib.metadata.store_account_id, Some(2112));
        assert_eq!(lib.metadata.cloud_library_state, Some(CloudLibraryState::Enabled));
        assert_eq!(
            lib.metadata.date_cloud_purchase_history_modified,
            jiff::Timestamp::from_second(1_613_088_000).ok()
        );
        assert_eq!(
            lib.metadata.date_account_lease_expires,
            AppleTimestamp::new(3_877_000_005).to_utc()
        );
        assert_eq!(
            lib.metadata.date_cloud_library_lease_expires,
            AppleTimestamp::new(3_877_000_000).to_utc()
        );
        assert_eq!(lib.metadata.cloud_sync_schema_version, Some(11));
        assert_eq!(lib.metadata.local_schema_version, Some(8));
        assert_eq!(
            lib.metadata.cloud_sync_session_id.as_deref(),
            Some("2112aabbccddeeff0011223344556677")
        );
        assert_eq!(
            lib.metadata.cloud_library_id.as_deref(),
            Some("1981fedcba9876543210abcdef012345")
        );
        assert!(!lib.artists[0].playlist_only);
        assert_eq!(lib.artists[0].apple_music_store_artist_id, Some(900_001));
        assert_eq!(
            lib.artists[0].artwork_cache,
            Some(ArtworkCacheInfo {
                source_kind: 45,
                cache_state: 5,
                size_kind: 1,
                image_format: ArtworkImageFormat::Jpeg,
            })
        );
        assert_eq!(lib.pending_cloud_deletions.len(), 2);
        assert_eq!(lib.pending_cloud_deletions[0].cloud_saga_id, 198_102_112);
        assert_eq!(lib.pending_cloud_deletions[0].kind, CloudDeletionKind::FullLibraryDeletion);
        assert_eq!(lib.pending_cloud_deletions[1].kind, CloudDeletionKind::KeepPlaylistOnly);

        let t = &lib.tracks[0];
        assert_eq!(t.title.as_deref(), Some("Tom Sawyer"));
        assert_eq!(t.genre.as_deref(), Some("Progressive Rock"));
        assert_eq!(t.audio_channel_count, Some(2));
        assert_eq!(t.file_type_fourcc.as_deref(), Some("M4A "));
        assert_eq!(t.codec_fourcc.as_deref(), Some("mp4a"));
        assert!(t.has_been_played);
        assert_eq!(t.is_apple_digital_master, Some(true));
        assert_eq!(t.has_catalog_synced_lyrics, Some(true));
        assert_eq!(t.is_cloud_unavailable, Some(false));
        assert_eq!(t.is_available_in_catalog, Some(true));
        assert!(t.audio_traits.contains(AudioTraits::HI_RES_LOSSLESS));
        assert!(t.audio_traits.contains(AudioTraits::LOSSLESS));
        assert!(!t.audio_traits.contains(AudioTraits::DOLBY_ATMOS));
        assert_eq!(
            t.downloaded_audio_traits,
            AudioTraits::DOLBY_ATMOS | AudioTraits::SPATIAL_AUDIO
        );
        assert_eq!(t.suggestion_flag, SuggestionFlag::Favorite);
        assert!(t.suggestion_locally_modified);
        assert_eq!(t.sort_modes.show, SortMode::AutoGenerated);
        assert_eq!(t.date_added, AppleTimestamp::new(3_800_000_000).to_utc_with_offset(-10_800));
        assert_eq!(t.date_has_been_played_modified, AppleTimestamp::new(3_790_000_000).to_utc());
        assert_eq!(t.embedded_artwork, Some(EmbeddedArtworkKind::Embedded));
        assert!(t.has_embedded_artwork());
        assert_eq!(
            t.artwork_cache,
            Some(ArtworkCacheInfo {
                source_kind: 12,
                cache_state: 8,
                size_kind: 1,
                image_format: ArtworkImageFormat::Jpeg,
            })
        );
        assert_eq!(
            t.gapless,
            Some(TrackGaplessInfo {
                encoder_delay: 2112,
                encoder_padding: 576,
                flags: 1,
                total_samples: 10_804_500,
                last_eight_frames_offset: 0,
            })
        );
        assert_eq!(
            t.drm,
            Some(TrackDrmInfo {
                account_id: None,
                platform: 1,
                version_restrictions: 0x0701_0100,
            })
        );
        assert!(!t.purchased);
        assert_eq!(t.equalizer_preset.as_ref().map(|e| e.name.as_str()), Some("Rock"));

        // Verify directory bundle resolution and non-fatal sidecar warning collection
        {
            let tmp_bundle_root = tempfile::tempdir().expect("create bundle tempdir");
            let nested_bundle = tmp_bundle_root.path().join("Rush Library.musiclibrary");
            std::fs::create_dir_all(&nested_bundle).expect("create nested .musiclibrary");
            std::fs::write(nested_bundle.join("Library.musicdb"), &encrypted_musicdb)
                .expect("write synthetic Library.musicdb");
            std::fs::write(nested_bundle.join("Preferences.plist"), b"not-valid-plist")
                .expect("write invalid sidecar plist");

            let opened_from_parent =
                Library::open(tmp_bundle_root.path()).expect("open parent of .musiclibrary");
            assert_eq!(opened_from_parent, lib);
            assert_eq!(opened_from_parent.sidecar_warnings().len(), 1);
        }

        // Verify Apple TV .tvlibrary / Library.tvdb bundle resolution
        {
            let tmp_tv_root = tempfile::tempdir().expect("create tv bundle tempdir");
            let tv_bundle = tmp_tv_root.path().join("Rush TV Library.tvlibrary");
            std::fs::create_dir_all(&tv_bundle).expect("create nested .tvlibrary");
            let tv_db = tv_bundle.join("Library.tvdb");
            std::fs::write(&tv_db, &encrypted_musicdb).expect("write synthetic Library.tvdb");

            assert_eq!(RawLibraryFile::resolve_musicdb_path(&tv_bundle), tv_db);
            assert_eq!(RawLibraryFile::resolve_musicdb_path(tmp_tv_root.path()), tv_db);
            let opened_tv = Library::open(tmp_tv_root.path()).expect("open parent of .tvlibrary");
            assert_eq!(opened_tv, lib);
        }

        #[cfg(feature = "json")]
        {
            let model_json = serde_json::to_string_pretty(&lib).expect("serialize Library model");
            let deser: Library = serde_json::from_str(&model_json).expect("deserialize Library");
            assert_eq!(deser, lib);
            assert!(deser.track_by_id("DD00000000000004").is_some());
            assert_eq!(deser.album_tracks("AA00000000000001").count(), 1);
            assert_eq!(deser.artist_tracks("BB00000000000002").count(), 1);

            let export_json = lib
                .to_export_json_pretty()
                .expect("serialize unified LibraryExport to JSON");
            let exported: serde_json::Value =
                serde_json::from_str(&export_json).expect("parse LibraryExport JSON");
            assert_eq!(exported["schema_version"], EXPORT_SCHEMA_VERSION);
            assert_eq!(exported["tracks"][0]["title"], "Tom Sawyer");
            assert_eq!(exported["library_metadata"]["app_version"], "1.7.0.156");

            // Layer-1 RawLibraryFile lossless JSON round-trip & compact hex buffer check
            let raw_json_pretty =
                parsed_raw.to_json_pretty().expect("RawLibraryFile::to_json_pretty");
            let raw_json_compact =
                parsed_raw.to_json_compact().expect("RawLibraryFile::to_json_compact");
            assert!(!raw_json_compact.contains('\n'));

            let raw_val: serde_json::Value =
                serde_json::from_str(&raw_json_compact).expect("parse RawLibraryFile JSON");
            assert!(
                raw_val["outer_header"]["version_bytes"]
                    .as_str()
                    .is_some_and(|s| s.len() == 64),
                "version_bytes must serialize as a 64-char hex string"
            );
            assert!(
                raw_val["trailing_bytes"].is_string(),
                "trailing_bytes must serialize as a hex string"
            );

            let raw_from_json = RawLibraryFile::from_json_str(&raw_json_pretty)
                .expect("RawLibraryFile::from_json_str");
            assert_eq!(raw_from_json, parsed_raw);
            assert_eq!(
                raw_from_json
                    .to_raw_bytes()
                    .expect("reserialize RawLibraryFile after JSON round-trip"),
                decrypted_raw
            );

            let tmp_dir = tempfile::tempdir().expect("create tempdir for raw export_json");
            let raw_json_path = tmp_dir.path().join("raw.json");
            parsed_raw
                .export_json(&raw_json_path)
                .expect("RawLibraryFile::export_json");
            let raw_from_file = RawLibraryFile::from_json_str(
                &std::fs::read_to_string(&raw_json_path).expect("read raw.json"),
            )
            .expect("parse raw.json");
            assert_eq!(raw_from_file, parsed_raw);
        }

        #[cfg(feature = "sqlite")]
        {
            let tmp_dir = tempfile::tempdir().expect("create tempdir");
            let tmp_sqlite = tmp_dir.path().join("musicdb_synthetic_test.sqlite");
            lib.export_sqlite(&tmp_sqlite).expect("export_sqlite");
            assert!(tmp_sqlite.is_file());

            let conn = rusqlite::Connection::open(&tmp_sqlite).expect("open exported sqlite");
            let (track_genre, catalog_genre, local_mod): (String, String, i64) = conn
                .query_row(
                    "SELECT genre, album_catalog_genre, suggestion_locally_modified FROM v_tracks_enriched",
                    [],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .expect("query v_tracks_enriched");
            assert_eq!(track_genre, "Progressive Rock");
            assert_eq!(catalog_genre, "Hard Rock");
            assert_eq!(local_mod, 1);
        }
    }

    struct SpanInvariantChecker {
        visited: usize,
        enforce_order: bool,
        min_start: usize,
        prev_end: usize,
    }

    impl SpanInvariantChecker {
        fn for_struct(magic_prefixed: bool) -> Self {
            Self {
                visited: 0,
                enforce_order: true,
                min_start: if magic_prefixed { 4 } else { 0 },
                prev_end: 0,
            }
        }

        fn for_tree() -> Self {
            Self {
                visited: 0,
                enforce_order: false,
                min_start: 0,
                prev_end: 0,
            }
        }
    }

    impl crate::sections::unknown::UnknownVisitor for SpanInvariantChecker {
        fn visit_unknown<T: crate::sections::unknown::UnknownValue>(
            &mut self,
            ctx: crate::sections::unknown::UnknownContext,
            field_name: &str,
            span: crate::sections::unknown::UnknownSpan,
            value: &Unknown<T>,
        ) {
            let section = ctx.section;
            self.visited += 1;
            let start = span.start();
            assert!(
                start >= self.min_start,
                "span start {start} < {} for {section}.{field_name}",
                self.min_start
            );
            if self.enforce_order {
                assert!(
                    self.prev_end <= start,
                    "overlapping or out-of-order span for {section}.{field_name}: prev_end={}, start={start}",
                    self.prev_end
                );
            }
            match span {
                crate::sections::unknown::UnknownSpan::Fixed { start, end } => {
                    let expected_len = T::WIRE_LEN
                        .expect("Fixed span must only be used with fixed-width UnknownValue");
                    assert_eq!(
                        end - start,
                        expected_len,
                        "span length mismatch for {section}.{field_name}"
                    );
                    self.prev_end = end;
                }
                crate::sections::unknown::UnknownSpan::Tail { start, len } => {
                    if section != crate::sections::unknown::UnknownSection::File {
                        assert!(
                            start > 0,
                            "tail span start should be > 0 for {section}.{field_name}"
                        );
                    }
                    self.prev_end = start.saturating_add(len);
                }
            }
            let _ = value.is_zero();
        }
    }

    fn check_struct_spans<V: crate::sections::unknown::VisitUnknowns>(
        item: &V,
        section: crate::sections::unknown::UnknownSection,
        magic_prefixed: bool,
    ) {
        let mut checker = SpanInvariantChecker::for_struct(magic_prefixed);
        item.visit_unknowns(
            crate::sections::unknown::UnknownContext::for_section(section),
            &mut checker,
        );
        assert!(checker.visited > 0, "expected unknown fields in {section}");
    }

    fn wrap_boma_section(subtype: u32, total_size: u32, payload: BomaPayload) -> BomaSection {
        BomaSection {
            header_size: 20,
            total_size,
            subtype,
            unk_16_end: Unknown::new(TailBytes::new()),
            payload,
        }
    }

    fn build_span_test_master_and_lists(outer_header: &HfmaHeader) -> Vec<HsmaSection> {
        use crate::sections::PaddingSection;
        use crate::sections::boma::BomaStringSection;
        use crate::sections::library_master::{LibraryMasterHeader, LibraryMasterSection};
        use crate::sections::social::{
            SocialProfileItem, SocialProfileItemHeader, SocialProfileListHeader,
            SocialProfileListSection,
        };

        let raw_boma = |subtype, len| {
            wrap_boma_section(
                subtype,
                20 + u32::try_from(len).unwrap(),
                BomaPayload::Unknown {
                    raw_bytes: vec![0; len],
                },
            )
        };
        let str_boma = wrap_boma_section(
            0x0002,
            36,
            BomaPayload::StringSection(BomaStringSection {
                encoding: 2,
                string_byte_len: 0,
                parent_subtype_counter: 0,
                unk_12: Unknown::new(0),
                raw_string_bytes: Vec::new(),
            }),
        );
        let hsma = |child| HsmaSection {
            header: HsmaHeader::default(),
            child,
        };
        vec![
            HsmaSection {
                header: HsmaHeader {
                    header_size: 56,
                    ..Default::default()
                },
                child: HsmaChild::InnerHfma(outer_header.clone()),
            },
            hsma(HsmaChild::LibraryMaster(LibraryMasterSection {
                header: LibraryMasterHeader {
                    header_size: 160,
                    ..Default::default()
                },
                bomas: vec![raw_boma(0x01F6, 20), raw_boma(0x01FF, 44), str_boma],
            })),
            hsma(HsmaChild::AlbumList(AlbumListSection {
                header: AlbumListHeader::default(),
                albums: vec![AlbumItem {
                    header: AlbumItemHeader::default(),
                    bomas: Vec::new(),
                }],
            })),
            hsma(HsmaChild::ArtistList(ArtistListSection {
                header: ArtistListHeader::default(),
                artists: vec![ArtistItem {
                    header: ArtistItemHeader::default(),
                    bomas: Vec::new(),
                }],
            })),
            hsma(HsmaChild::SocialProfileList(SocialProfileListSection {
                header: SocialProfileListHeader::default(),
                profiles: vec![SocialProfileItem {
                    header: SocialProfileItemHeader::default(),
                    bomas: Vec::new(),
                }],
            })),
            hsma(HsmaChild::Padding(PaddingSection {
                section_size: 8,
                raw_bytes: Unknown::new(vec![0; 8]),
            })),
        ]
    }

    fn build_span_test_track_bomas() -> Vec<BomaSection> {
        vec![
            BomaSection {
                header_size: 20,
                total_size: 384,
                subtype: 0x0001,
                unk_16_end: Unknown::new(TailBytes::new()),
                payload: BomaPayload::TrackNumerics(Box::default()),
            },
            BomaSection {
                header_size: 20,
                total_size: 72,
                subtype: 0x0017,
                unk_16_end: Unknown::new(TailBytes::new()),
                payload: BomaPayload::TrackPlaysSkips(TrackPlaysSkips::default()),
            },
            BomaSection {
                header_size: 20,
                total_size: 104,
                subtype: 0x0024,
                unk_16_end: Unknown::new(TailBytes::new()),
                payload: BomaPayload::VideoInfo(Box::default()),
            },
        ]
    }

    fn build_span_test_tracks_and_playlists() -> Vec<HsmaSection> {
        use crate::sections::playlist::{
            CompactPlaylistTrackItem, PlaylistItem, PlaylistItemHeader, PlaylistListHeader,
            PlaylistListSection, PlaylistTrackItem, SlstSection, SmartPlaylistRule,
            SmartPlaylistRuleArguments, SmartRuleChild,
        };

        let lpma_header = PlaylistItemHeader {
            header_size: 368,
            unk_328_340: Some(Unknown::new([1; 12])),
            unk_348_356: Some(Unknown::new(2)),
            unk_360_368: Some(Unknown::new(3)),
            ..Default::default()
        };
        let slst = SlstSection {
            rule_count: 1,
            rules: vec![SmartPlaylistRule {
                field_id: 0,
                comparison_method: 0,
                is_nested_rule_group: 1,
                unk_12_44: Unknown::new([0; 32]),
                unk_44: Unknown::new(0),
                unk_48: Unknown::new(0),
                child_size: 260,
                child: SmartRuleChild::Nested(Box::new(SlstSection {
                    rule_count: 1,
                    rules: vec![SmartPlaylistRule {
                        field_id: 2,
                        comparison_method: 1,
                        is_nested_rule_group: 0,
                        unk_12_44: Unknown::new([0; 32]),
                        unk_44: Unknown::new(0),
                        unk_48: Unknown::new(0),
                        child_size: 68,
                        child: SmartRuleChild::Arguments(SmartPlaylistRuleArguments::default()),
                    }],
                    ..Default::default()
                })),
            }],
            ..Default::default()
        };
        let playlist_bomas = vec![
            wrap_boma_section(0x0064, 132, BomaPayload::SmartPlaylistOptions(Box::default())),
            wrap_boma_section(0x0065, 156, BomaPayload::SmartPlaylistRules(Box::new(slst))),
            wrap_boma_section(0x00CE, 88, BomaPayload::PlaylistItem(PlaylistTrackItem::default())),
            wrap_boma_section(
                0x00DA,
                52,
                BomaPayload::PlaylistItemCompact(CompactPlaylistTrackItem::default()),
            ),
        ];
        vec![
            HsmaSection {
                header: HsmaHeader::default(),
                child: HsmaChild::TrackList(TrackListSection {
                    header: TrackListHeader::default(),
                    tracks: vec![TrackItem {
                        header: TrackItemHeader::default(),
                        bomas: build_span_test_track_bomas(),
                    }],
                }),
            },
            HsmaSection {
                header: HsmaHeader::default(),
                child: HsmaChild::PlaylistList(PlaylistListSection {
                    header: PlaylistListHeader::default(),
                    playlists: vec![PlaylistItem {
                        header: lpma_header,
                        bomas: playlist_bomas,
                    }],
                }),
            },
        ]
    }

    fn build_full_span_test_file() -> RawLibraryFile {
        let outer_header = HfmaHeader {
            header_size: 164,
            extra_bytes: Unknown::new(vec![0x11, 0x22, 0x33, 0x44]),
            ..Default::default()
        };
        let mut sections = build_span_test_master_and_lists(&outer_header);
        sections.extend(build_span_test_tracks_and_playlists());
        RawLibraryFile {
            outer_header,
            sections,
            trailing_bytes: Unknown::new(Vec::new()),
        }
    }

    fn check_payload_spans() {
        use crate::sections::boma::BomaStringSection;
        use crate::sections::playlist::{
            SmartPlaylistOptions, SmartPlaylistRule, SmartPlaylistRuleArguments, SmartRuleChild,
        };
        use crate::sections::unknown::UnknownSection;

        check_struct_spans(&TrackNumerics::default(), UnknownSection::TrackNumerics, false);
        check_struct_spans(&TrackPlaysSkips::default(), UnknownSection::TrackPlaysSkips, false);
        check_struct_spans(&VideoInfo::default(), UnknownSection::VideoInfo, false);
        check_struct_spans(
            &SmartPlaylistOptions::default(),
            UnknownSection::SmartPlaylistOptions,
            false,
        );
        check_struct_spans(
            &BomaStringSection {
                encoding: 2,
                string_byte_len: 0,
                parent_subtype_counter: 0,
                unk_12: Unknown::new(0),
                raw_string_bytes: Vec::new(),
            },
            UnknownSection::BomaString,
            false,
        );
        check_struct_spans(
            &SmartPlaylistRule {
                field_id: 2,
                comparison_method: 1,
                is_nested_rule_group: 0,
                unk_12_44: Unknown::new([0; 32]),
                unk_44: Unknown::new(0),
                unk_48: Unknown::new(0),
                child_size: 0,
                child: SmartRuleChild::Raw(Unknown::new(Vec::new())),
            },
            UnknownSection::SmartPlaylistRule,
            false,
        );
        check_struct_spans(
            &SmartPlaylistRuleArguments::default(),
            UnknownSection::SmartPlaylistRuleArguments,
            false,
        );
    }

    fn check_header_spans(outer_header: &HfmaHeader) {
        use crate::sections::PaddingSection;
        use crate::sections::library_master::LibraryMasterHeader;
        use crate::sections::playlist::{
            CompactPlaylistTrackItem, PlaylistItemHeader, PlaylistListHeader, PlaylistTrackItem,
            SlstSection,
        };
        use crate::sections::social::{SocialProfileItemHeader, SocialProfileListHeader};
        use crate::sections::unknown::UnknownSection as Sec;

        check_struct_spans(outer_header, Sec::HfmaOuter, true);
        check_struct_spans(&HsmaHeader::default(), Sec::Hsma, true);
        check_struct_spans(&LibraryMasterHeader::default(), Sec::LibraryMaster, true);
        let plma_194 = LibraryMasterHeader {
            header_size: 194,
            unk_160_170: Some(Unknown::new([1; 10])),
            library_domain: Some(1),
            cloud_sync_schema_version: Some(11),
            local_schema_version: Some(8),
            date_cloud_library_lease_expires: Some(AppleTimestamp::new(3_877_000_000)),
            unk_tail: Unknown::new(vec![2; 8]),
            ..Default::default()
        };
        check_struct_spans(&plma_194, Sec::LibraryMaster, true);
        check_struct_spans(&AlbumListHeader::default(), Sec::AlbumList, true);
        check_struct_spans(&AlbumItemHeader::default(), Sec::AlbumItem, true);
        check_struct_spans(&ArtistListHeader::default(), Sec::ArtistList, true);
        check_struct_spans(&ArtistItemHeader::default(), Sec::ArtistItem, true);
        check_struct_spans(&TrackListHeader::default(), Sec::TrackList, true);
        check_struct_spans(&TrackItemHeader::default(), Sec::TrackItem, true);
        check_struct_spans(&PlaylistListHeader::default(), Sec::PlaylistList, true);
        let lpma_368 = PlaylistItemHeader {
            header_size: 368,
            unk_328_340: Some(Unknown::new([1; 12])),
            unk_348_356: Some(Unknown::new(2)),
            unk_360_368: Some(Unknown::new(3)),
            ..Default::default()
        };
        check_struct_spans(&lpma_368, Sec::PlaylistItem, true);
        check_struct_spans(&SocialProfileListHeader::default(), Sec::SocialProfileList, true);
        check_struct_spans(&SocialProfileItemHeader::default(), Sec::SocialProfileItem, true);
        check_struct_spans(&PlaylistTrackItem::default(), Sec::PlaylistTrack, true);
        check_struct_spans(&CompactPlaylistTrackItem::default(), Sec::CompactPlaylistTrack, true);
        check_struct_spans(
            &PaddingSection {
                section_size: 8,
                raw_bytes: Unknown::new(vec![0; 4]),
            },
            Sec::Padding,
            true,
        );
        check_struct_spans(&SlstSection::default(), Sec::Slst, true);
    }

    #[test]
    fn test_unknown_span_invariants() {
        use crate::sections::unknown::{UnknownContext, UnknownSection, VisitUnknowns};

        let raw = build_full_span_test_file();
        check_header_spans(&raw.outer_header);
        check_payload_spans();

        let mut tree_checker = SpanInvariantChecker::for_tree();
        raw.visit_unknowns(UnknownContext::for_section(UnknownSection::File), &mut tree_checker);
        assert!(tree_checker.visited > 80);
    }

    #[test]
    fn test_smart_rule_be_unknown_roundtrip() {
        use std::io::Cursor;

        use binrw::{BinRead, BinWrite};

        use crate::sections::playlist::{
            SlstSection, SmartPlaylistRule, SmartPlaylistRuleArguments, SmartRuleChild,
        };
        use crate::sections::unknown::{
            Unknown, UnknownContext, UnknownSection, UnknownSpan, UnknownValue, UnknownVisitor,
            VisitUnknowns,
        };

        struct CountVisitor(usize);
        impl UnknownVisitor for CountVisitor {
            fn visit_unknown<T: UnknownValue>(
                &mut self,
                _ctx: UnknownContext,
                _field_name: &str,
                span: UnknownSpan,
                _value: &Unknown<T>,
            ) {
                self.0 += 1;
                if let UnknownSpan::Fixed { start, end } = span {
                    assert_eq!(end - start, T::WIRE_LEN.unwrap());
                }
            }
        }

        let rule = SmartPlaylistRule {
            field_id: 2,
            comparison_method: 1,
            is_nested_rule_group: 0,
            unk_12_44: Unknown::new([0x55; 32]),
            unk_44: Unknown::new(0x6677_8899),
            unk_48: Unknown::new(0xAABB_CCDD),
            child_size: 68,
            child: SmartRuleChild::Arguments(SmartPlaylistRuleArguments {
                arg_0: 1,
                arg_1: 10,
                arg_2: 20,
                arg_3: 30,
                arg_4: 40,
                arg_5: 50,
                unk_48_56: Unknown::new(60),
                unk_56_64: Unknown::new(70),
                unk_64: Unknown::new(0xDEAD_BEEF),
            }),
        };

        let slst = SlstSection {
            unk_4: Unknown::new(0x0102_0304),
            rule_count: 1,
            conjunction: 0,
            unk_16_136: Unknown::new([0x07; 120]),
            rules: vec![rule],
        };

        let mut buf = Vec::new();
        slst.write_be(&mut Cursor::new(&mut buf))
            .expect("write_be SlstSection");
        let parsed = SlstSection::read_be(&mut Cursor::new(&buf)).expect("read_be SlstSection");
        assert_eq!(parsed, slst);
        let mut visitor = CountVisitor(0);
        parsed.visit_unknowns(UnknownContext::for_section(UnknownSection::Slst), &mut visitor);
        assert_eq!(visitor.0, 8);
    }

    #[test]
    fn test_playlist_header_cloud_sync_and_saga_id_3_offsets() {
        use std::io::Cursor;

        use binrw::{BinRead, BinWrite};

        let header = PlaylistItemHeader {
            header_size: 368,
            total_size: 368,
            playlist_persistent_id: 0x2112_0000_0000_0001,
            cloud_playlist_saga_id_1: 0x0F43_650D,
            cloud_playlist_saga_id_2: 0x0F43_650D,
            is_cloud_synced: 1,
            cloud_playlist_saga_id_3: 0x0F43_650D,
            date_suggestion_flag_modified: Some(AppleTimestamp::new(0)),
            unk_328_340: Some(Unknown::new([0; 12])),
            author_social_profile_persistent_id: Some(0),
            unk_348_356: Some(Unknown::new(0)),
            date_added: Some(AppleTimestamp::new(0)),
            unk_360_368: Some(Unknown::new(0)),
            ..Default::default()
        };

        let mut buf = Vec::new();
        header
            .write_le(&mut Cursor::new(&mut buf))
            .expect("write_le PlaylistItemHeader");
        assert_eq!(buf.len(), 368);
        assert_eq!(&buf[214..218], &1u32.to_le_bytes());
        assert_eq!(&buf[218..222], &0x0F43_650Du32.to_le_bytes());

        let parsed = PlaylistItemHeader::read_le(&mut Cursor::new(&buf))
            .expect("read_le PlaylistItemHeader");
        assert_eq!(parsed, header);
    }

    #[test]
    fn test_unknown_section_registry_and_span_helpers() {
        use std::collections::HashSet;

        use crate::sections::unknown::{UnknownSection, UnknownSpan};

        let names: HashSet<&str> = UnknownSection::ALL.iter().map(|s| s.as_str()).collect();
        assert_eq!(
            names.len(),
            UnknownSection::ALL.len(),
            "UnknownSection::ALL canonical names must be unique"
        );
        for &sec in UnknownSection::ALL {
            if let Some(parent) = sec.boma_parent() {
                assert_eq!(parent.boma_child(), sec);
            }
        }
        assert!(UnknownSpan::Tail { start: 16, len: 0 }.is_empty());
        assert_eq!(UnknownSpan::Tail { start: 16, len: 4 }.len(), 4);
        assert_eq!(UnknownSpan::Fixed { start: 20, end: 24 }.len(), 4);
    }

    #[derive(Default)]
    struct ContextCapture(std::collections::HashSet<&'static str>);

    impl crate::sections::unknown::UnknownVisitor for ContextCapture {
        fn visit_unknown<T: crate::sections::unknown::UnknownValue>(
            &mut self,
            ctx: crate::sections::unknown::UnknownContext,
            field_name: &str,
            span: crate::sections::unknown::UnknownSpan,
            _value: &Unknown<T>,
        ) {
            use crate::sections::unknown::{UnknownEntity, UnknownSection, UnknownSubcontext};
            if ctx.section == UnknownSection::File
                && field_name == "trailing_bytes"
                && span.len() == 2
            {
                assert_eq!(ctx.entity, UnknownEntity::Library);
                self.0.insert("trailing");
            }
            if ctx.section == UnknownSection::SmartPlaylistRule && field_name == "raw_child" {
                self.0.insert("raw_rule");
            }
            if matches!(ctx.subcontext, Some(UnknownSubcontext::TrackNumerics { .. })) {
                self.0.insert("track_numerics_subctx");
            }
        }

        fn visit_unhandled_boma(
            &mut self,
            ctx: crate::sections::unknown::UnknownContext,
            subtype: u32,
            raw_bytes: &[u8],
        ) {
            if ctx.section == crate::sections::unknown::UnknownSection::PlmaBoma
                && subtype == 0x01F6
                && !raw_bytes.is_empty()
            {
                self.0.insert("unhandled_boma");
            }
        }

        fn visit_unknown_hsma(
            &mut self,
            ctx: crate::sections::unknown::UnknownContext,
            section_kind: u32,
            kind: SectionKind,
            signature: [u8; 4],
            raw_bytes: &[u8],
        ) {
            if ctx.section == crate::sections::unknown::UnknownSection::Hsma
                && section_kind == 10
                && kind == SectionKind::Trailer
                && signature == *b"TRLR"
                && raw_bytes == [1, 2, 3, 4]
            {
                self.0.insert("unknown_hsma");
            }
        }
    }

    #[test]
    fn test_visit_unknowns_context_and_opaque_payloads() {
        use crate::sections::unknown::{UnknownContext, UnknownSection, VisitUnknowns};

        let mut raw = build_full_span_test_file();
        raw.trailing_bytes = Unknown::new(vec![0xDE, 0xAD]);
        raw.sections.push(HsmaSection {
            header: HsmaHeader {
                header_size: 56,
                total_size: 60,
                section_kind: 10,
                total_size_64: 0,
                unk_24_end: Unknown::new(vec![0; 32]),
            },
            child: HsmaChild::Unknown {
                kind: SectionKind::Trailer,
                signature: *b"TRLR",
                raw_bytes: vec![1, 2, 3, 4],
            },
        });

        let mut cap = ContextCapture::default();
        raw.visit_unknowns(UnknownContext::for_section(UnknownSection::File), &mut cap);

        let raw_rule = SmartPlaylistRule {
            field_id: 2,
            comparison_method: 1,
            is_nested_rule_group: 0,
            unk_12_44: Unknown::new([0; 32]),
            unk_44: Unknown::new(0),
            unk_48: Unknown::new(0),
            child_size: 3,
            child: SmartRuleChild::Raw(Unknown::new(vec![0xAA, 0xBB, 0xCC])),
        };
        raw_rule.visit_unknowns(
            UnknownContext::for_section(UnknownSection::SmartPlaylistRule),
            &mut cap,
        );

        let unknown_boma = BomaSection {
            header_size: 20,
            total_size: 24,
            subtype: 0x01F6,
            unk_16_end: Unknown::new(TailBytes::from_vec(vec![0; 4])),
            payload: BomaPayload::Unknown {
                raw_bytes: vec![1, 2, 3, 4],
            },
        };
        unknown_boma
            .visit_unknowns(UnknownContext::for_section(UnknownSection::LibraryMaster), &mut cap);

        for tag in [
            "trailing",
            "raw_rule",
            "track_numerics_subctx",
            "unhandled_boma",
            "unknown_hsma",
        ] {
            assert!(cap.0.contains(tag), "missing captured event: {tag}");
        }
    }
}
