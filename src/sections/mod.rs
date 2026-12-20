//! Layer-1 lossless binary AST for Apple Music `.musicdb` files (`hfma`, `hsma`, `plma`, `lama`, `lAma`, `ltma`, `lPma`, `DCma`, `Lsma`, `boma`).
//!
//! # Serialization & Mutation Caveats
//!
//! Every section type derives or implements [`binrw::BinWrite`] so parsed files can be verified
//! via byte-for-byte lossless round-tripping (`RawLibraryFile::from_raw_bytes(b)?.to_raw_bytes()? == b`).
//! Fields remain `pub` for inspection, research, and synthetic fixture construction, **not**
//! because this module is a high-level `.musicdb` editor. If you choose to mutate a
//! [`RawLibraryFile`] and serialize it back out, you are responsible for maintaining all binary
//! invariants yourself:
//!
//! 1. **Raw byte buffers are the wire source of truth:** [`BomaStringSection::raw_string_bytes`],
//!    `raw_bytes` fields on [`BomaPayload`] / [`SmartRuleChild`] variants, etc. are what
//!    [`binrw::BinWrite`] emits. String text is decoded on demand via [`BomaStringSection::decode_text`],
//!    [`BomaSection::decode_text`], and [`SmartRuleChild::decode_text`]; on [`BomaPayload::Book`],
//!    the derived `extracted_path` and `components` views are ignored during serialization.
//! 2. **Framing sizes and counts are written verbatim:** `header_size`, `total_size`,
//!    `total_size_64`, `boma_count`, `string_byte_len`, `track_count`, `file_size`, etc. are
//!    **not** recomputed from children. Resizing a payload or adding/removing items without
//!    updating every enclosing header produces invalid framing. Call
//!    [`RawLibraryFile::validate_framing`] to check these invariants before serializing a
//!    hand-edited tree.
//! 3. **Cross-file Apple Music state:** Apple Music couples `Library.musicdb` with
//!    `revision_hash`, `Library Preferences.musicdb`, `artwork.sqlite`, and iCloud Music Library
//!    sync state — always work on a backup before feeding modified files to Apple Music.

/// `lama` and `iama` album list and album item binary structures.
pub mod album;
/// `lAma` and `iAma` artist list and artist item binary structures.
pub mod artist;
pub mod boma;
/// `DCma` and `dCma` pending offline cloud deletion binary structures.
pub mod cloud_deletion;
pub mod header;
/// `plma` library master section binary structures.
pub mod library_master;
/// `lPma`, `lpma`, `ipfa`, `IPfa`, and `SLst` playlist binary structures.
pub mod playlist;
/// `Lsma` and `isma` social profile binary structures.
pub mod social;
/// `AppleTimestamp` newtype for 32-bit HFS+ epoch timestamps.
pub mod timestamp;
/// `ltma`, `itma`, and `TrackNumerics` track binary structures.
pub mod track;
pub mod unknown;
mod validate;

use std::io::{Cursor, Read, Seek, SeekFrom, Write};
use std::path::Path;

use binrw::{BinRead, BinResult, BinWrite, Endian, binrw};

use crate::crypto::{
    DEFAULT_MUSICDB_KEY, compress_and_encrypt_bytes, decrypt_and_decompress_bytes, load_raw_musicdb,
};
use crate::error::{MusicDbError, Result};

pub use album::{AlbumItem, AlbumItemHeader, AlbumListHeader, AlbumListSection};
pub use artist::{ArtistItem, ArtistItemHeader, ArtistListHeader, ArtistListSection};
pub use boma::{BomaPayload, BomaPayloadKind, BomaSection, BomaStringSection, BomaSubtype};
pub use cloud_deletion::{CloudDeletionItem, CloudDeletionListHeader, CloudDeletionListSection};
pub use header::{HfmaHeader, HsmaHeader, SectionKind};
pub use library_master::{LibraryMasterHeader, LibraryMasterSection};
pub use playlist::{
    CompactPlaylistTrackItem, PlaylistItem, PlaylistItemHeader, PlaylistListHeader,
    PlaylistListSection, PlaylistTrackItem, SlstSection, SmartPlaylistOptions, SmartPlaylistRule,
    SmartPlaylistRuleArguments, SmartRuleChild,
};
pub use social::{
    SocialProfileItem, SocialProfileItemHeader, SocialProfileListHeader, SocialProfileListSection,
};
pub use timestamp::AppleTimestamp;
pub use track::{
    TrackItem, TrackItemHeader, TrackListHeader, TrackListSection, TrackNumerics, TrackPlaysSkips,
    VideoInfo,
};
pub use unknown::{
    TailBytes, Unknown, UnknownContext, UnknownEntity, UnknownSection, UnknownSpan,
    UnknownSubcontext, UnknownValue, UnknownVisitor, VisitUnknowns,
};
use unknown::{read_unknown_tail, visit_unknowns};
pub use validate::FramingIssue;

/// Compact lowercase-hex serde adapters for non-`Unknown` raw byte buffers in Layer 1.
#[cfg(feature = "serde")]
pub(crate) mod serde_hex {
    use serde::de::Error as _;
    use serde::{Deserialize, Deserializer, Serializer};

    pub(crate) fn serialize<S: Serializer>(bytes: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&hex::encode(bytes))
    }

    pub(crate) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Vec<u8>, D::Error> {
        let s: String = Deserialize::deserialize(deserializer)?;
        hex::decode(&s).map_err(D::Error::custom)
    }

    pub(crate) mod fixed {
        use serde::de::Error as _;
        use serde::{Deserialize, Deserializer, Serializer};

        pub(crate) fn serialize<const N: usize, S: Serializer>(
            bytes: &[u8; N],
            serializer: S,
        ) -> Result<S::Ok, S::Error> {
            serializer.serialize_str(&hex::encode(bytes))
        }

        pub(crate) fn deserialize<'de, const N: usize, D: Deserializer<'de>>(
            deserializer: D,
        ) -> Result<[u8; N], D::Error> {
            let s: String = Deserialize::deserialize(deserializer)?;
            let expected_hex_len = N.saturating_mul(2);
            if s.len() != expected_hex_len {
                return Err(D::Error::custom(format!(
                    "expected {expected_hex_len} hex chars ({N} bytes), got {}",
                    s.len()
                )));
            }
            let vec = hex::decode(&s).map_err(D::Error::custom)?;
            vec.try_into().map_err(|v: Vec<u8>| {
                D::Error::custom(format!("expected {N} bytes, got {}", v.len()))
            })
        }
    }
}

/// Returns the number of bytes remaining from the current cursor position to the end of `reader`.
pub(crate) fn remaining_stream_bytes<R: Seek>(reader: &mut R) -> BinResult<u64> {
    let pos = reader.stream_position()?;
    let end = reader.seek(SeekFrom::End(0))?;
    reader.seek(SeekFrom::Start(pos))?;
    Ok(end.saturating_sub(pos))
}

fn validated_header_tail_len<R: Seek>(
    reader: &mut R,
    header_size: u32,
    min_header_size: u32,
    section: &'static str,
) -> BinResult<usize> {
    let pos = reader.stream_position()?;
    let Some(tail_len_u32) = header_size.checked_sub(min_header_size) else {
        return Err(binrw::Error::Custom {
            pos,
            err: Box::new(MusicDbError::InvalidHeaderSize {
                section,
                header_size,
                min_size: min_header_size,
            }),
        });
    };
    let tail_len_u64 = u64::from(tail_len_u32);
    let remaining = remaining_stream_bytes(reader)?;
    if tail_len_u64 > remaining {
        return Err(binrw::Error::Custom {
            pos,
            err: Box::new(MusicDbError::TruncatedSection {
                section: section.to_string(),
                offset: pos,
                needed: tail_len_u64,
                available: remaining,
            }),
        });
    }
    usize::try_from(tail_len_u32).map_err(|_| binrw::Error::Custom {
        pos,
        err: Box::new(MusicDbError::TruncatedSection {
            section: section.to_string(),
            offset: pos,
            needed: tail_len_u64,
            available: remaining,
        }),
    })
}

/// Validates that `header_size >= min_header_size` and reads the remaining `header_size - min_header_size`
/// header bytes after checking that enough bytes remain in `reader`.
pub(crate) fn read_header_tail<R: Read + Seek>(
    reader: &mut R,
    _endian: Endian,
    (header_size, min_header_size, section): (u32, u32, &'static str),
) -> BinResult<Vec<u8>> {
    let tail_len = validated_header_tail_len(reader, header_size, min_header_size, section)?;
    let mut buf = vec![0u8; tail_len];
    reader.read_exact(&mut buf)?;
    Ok(buf)
}

/// Validates that `header_size >= min_header_size` and reads the remaining `header_size - min_header_size`
/// header bytes into an inline-optimized [`TailBytes`] buffer.
pub(crate) fn read_header_tail_bytes<R: Read + Seek>(
    reader: &mut R,
    _endian: Endian,
    (header_size, min_header_size, section): (u32, u32, &'static str),
) -> BinResult<TailBytes> {
    let tail_len = validated_header_tail_len(reader, header_size, min_header_size, section)?;
    Ok(TailBytes::read_exact_len(reader, tail_len)?)
}

/// Reads `count` items of type `T`, verifying that `count * min_item_bytes <= remaining_stream_bytes`
/// before allocating the vector.
pub(crate) fn read_bounded_vec<T, R>(
    reader: &mut R,
    endian: Endian,
    (count, min_item_bytes, section): (u32, u64, &'static str),
) -> BinResult<Vec<T>>
where
    T: for<'a> BinRead<Args<'a> = ()>,
    R: Read + Seek,
{
    let pos = reader.stream_position()?;
    let remaining = remaining_stream_bytes(reader)?;
    let min_needed =
        u64::from(count)
            .checked_mul(min_item_bytes)
            .ok_or_else(|| binrw::Error::Custom {
                pos,
                err: Box::new(MusicDbError::TruncatedSection {
                    section: section.to_string(),
                    offset: pos,
                    needed: u64::MAX,
                    available: remaining,
                }),
            })?;
    if min_needed > remaining {
        return Err(binrw::Error::Custom {
            pos,
            err: Box::new(MusicDbError::TruncatedSection {
                section: section.to_string(),
                offset: pos,
                needed: min_needed,
                available: remaining,
            }),
        });
    }
    let cap = usize::try_from(count).map_err(|_| binrw::Error::Custom {
        pos,
        err: Box::new(MusicDbError::TruncatedSection {
            section: section.to_string(),
            offset: pos,
            needed: min_needed,
            available: remaining,
        }),
    })?;
    let mut items = Vec::with_capacity(cap);
    for _ in 0..count {
        items.push(T::read_options(reader, endian, ())?);
    }
    Ok(items)
}

/// A `Read + Seek` window over `[start, end]` of an underlying reader in absolute stream coordinates.
///
/// Ensures both `read` and `remaining_stream_bytes` (via `SeekFrom::End(0)`) observe only the
/// item's declared byte budget rather than the rest of the enclosing section stream.
struct BoundedReader<'a, R> {
    inner: &'a mut R,
    start: u64,
    end: u64,
    pos: u64,
}

impl<'a, R> BoundedReader<'a, R> {
    const fn new(inner: &'a mut R, start: u64, end: u64) -> Self {
        Self {
            inner,
            start,
            end,
            pos: start,
        }
    }
}

impl<R: Read> Read for BoundedReader<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let avail = self.end.saturating_sub(self.pos);
        if avail == 0 {
            return Ok(0);
        }
        let max_len = usize::try_from(avail).unwrap_or(usize::MAX).min(buf.len());
        let Some(slice) = buf.get_mut(..max_len) else {
            return Ok(0);
        };
        let n = self.inner.read(slice)?;
        self.pos = self.pos.saturating_add(u64::try_from(n).unwrap_or(u64::MAX));
        Ok(n)
    }
}

impl<R: Seek> Seek for BoundedReader<'_, R> {
    fn seek(&mut self, style: SeekFrom) -> std::io::Result<u64> {
        let new_pos = match style {
            SeekFrom::Start(abs) => Some(abs),
            SeekFrom::End(off) => self.end.checked_add_signed(off),
            SeekFrom::Current(off) => self.pos.checked_add_signed(off),
        };
        let Some(new_pos) = new_pos.filter(|&p| p >= self.start) else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "invalid seek before bounded section start",
            ));
        };
        if new_pos != self.pos {
            self.inner.seek(SeekFrom::Start(new_pos))?;
            self.pos = new_pos;
        }
        Ok(self.pos)
    }
}

/// Reads `boma_count` child [`BomaSection`] items for an item record (`itma`, `iama`, `iAma`,
/// `lpma`, or `isma`) and validates that `header_size + sum(boma.total_size) == total_size`.
pub(crate) fn read_item_bomas<R: Read + Seek>(
    reader: &mut R,
    endian: Endian,
    (header_size, total_size, boma_count, item_section, boma_section): (
        u32,
        u32,
        u32,
        &'static str,
        &'static str,
    ),
) -> BinResult<Vec<BomaSection>> {
    let bomas_start = reader.stream_position()?;
    let Some(expected_bomas_bytes) = total_size.checked_sub(header_size) else {
        return Err(binrw::Error::Custom {
            pos: bomas_start,
            err: Box::new(MusicDbError::SectionBoundaryMismatch {
                section: item_section.to_string(),
                expected: u64::from(total_size),
                actual: u64::from(header_size),
            }),
        });
    };
    let expected_bomas_u64 = u64::from(expected_bomas_bytes);
    let remaining = remaining_stream_bytes(reader)?;
    if expected_bomas_u64 > remaining {
        return Err(binrw::Error::Custom {
            pos: bomas_start,
            err: Box::new(MusicDbError::TruncatedSection {
                section: item_section.to_string(),
                offset: bomas_start,
                needed: expected_bomas_u64,
                available: remaining,
            }),
        });
    }
    let expected_end =
        bomas_start
            .checked_add(expected_bomas_u64)
            .ok_or_else(|| binrw::Error::Custom {
                pos: bomas_start,
                err: Box::new(MusicDbError::TruncatedSection {
                    section: item_section.to_string(),
                    offset: bomas_start,
                    needed: u64::MAX,
                    available: remaining,
                }),
            })?;
    let mut bounded = BoundedReader::new(reader, bomas_start, expected_end);
    let bomas =
        read_bounded_vec::<BomaSection, _>(&mut bounded, endian, (boma_count, 16, boma_section))?;
    let actual_end = bounded.pos;
    if actual_end != expected_end {
        return Err(binrw::Error::Custom {
            pos: actual_end,
            err: Box::new(MusicDbError::SectionBoundaryMismatch {
                section: item_section.to_string(),
                expected: expected_end,
                actual: actual_end,
            }),
        });
    }
    Ok(bomas)
}

/// Padding / footer section (`LPma`, subtype 17 of `hsma`).
#[binrw]
#[brw(little, magic = b"LPma")]
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PaddingSection {
    /// Offset 4: Section size in bytes (typically 96, minimum 8).
    pub section_size: u32,
    /// Offset 8..`section_size`: Remaining bytes (offset `12..16` is constant `6` across 6-playlist, 36-playlist, 44-playlist, and 240-playlist libraries — not a playlist count).
    #[br(parse_with = read_unknown_tail, args(section_size, 8, "LPma"))]
    pub raw_bytes: Unknown<Vec<u8>>,
}

impl VisitUnknowns for PaddingSection {
    fn visit_unknowns<V: UnknownVisitor>(&self, ctx: UnknownContext, visitor: &mut V) {
        visit_unknowns!(
            visitor,
            ctx.with_section(UnknownSection::Padding),
            [(tail: self.raw_bytes, 8)]
        );
    }
}

/// A major `hsma` section boundary and its parsed child section tree.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct HsmaSection {
    /// The `hsma` boundary header (`56` bytes in standard libraries).
    pub header: HsmaHeader,
    /// The parsed, unknown, or skipped child section inside this `hsma` boundary.
    pub child: HsmaChild,
}

/// Child section inside an `hsma` boundary.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum HsmaChild {
    /// Subtype 3: Inner `hfma` header.
    InnerHfma(HfmaHeader),
    /// Subtype 6: `plma` Library Master.
    LibraryMaster(LibraryMasterSection),
    /// Subtype 4: `lama` Album List.
    AlbumList(AlbumListSection),
    /// Subtype 5: `lAma` Artist List.
    ArtistList(ArtistListSection),
    /// Subtype 1: `ltma` Track List.
    TrackList(TrackListSection),
    /// Subtype 2: `lPma` Playlist List.
    PlaylistList(PlaylistListSection),
    /// Subtype 8: `DCma` Pending Offline Cloud Deletions.
    PendingCloudDeletions(CloudDeletionListSection),
    /// Subtype 15: `Lsma` Social Profile List.
    SocialProfileList(SocialProfileListSection),
    /// Subtype 17: `LPma` Padding / Footer.
    Padding(PaddingSection),
    /// Any other / unknown `hsma` child (e.g. `Library Preferences.musicdb` or future subtype), preserved losslessly.
    Unknown {
        /// Section kind from [`HsmaHeader::kind`].
        kind: SectionKind,
        /// First 4 magic bytes of the child payload (or zeros if shorter than 4 bytes).
        #[cfg_attr(feature = "serde", serde(with = "crate::sections::serde_hex::fixed"))]
        signature: [u8; 4],
        /// Full raw bytes of the child section (`total_size - header_size`).
        #[cfg_attr(feature = "serde", serde(with = "crate::sections::serde_hex"))]
        raw_bytes: Vec<u8>,
    },
    /// A section intentionally skipped during [`RawLibraryFile::from_raw_bytes_filtered`],
    /// retaining its raw bytes so [`RawLibraryFile::to_raw_bytes`] remains 100% lossless.
    Skipped {
        /// Section kind from [`HsmaHeader::kind`].
        kind: SectionKind,
        /// Full unparsed raw bytes of the skipped child section (`total_size - header_size`).
        #[cfg_attr(feature = "serde", serde(with = "crate::sections::serde_hex"))]
        raw_bytes: Vec<u8>,
    },
}

impl HsmaSection {
    fn truncated_err(subtype: u32, offset: u64, needed: u64, available: u64) -> binrw::Error {
        binrw::Error::Custom {
            pos: offset,
            err: Box::new(MusicDbError::TruncatedSection {
                section: format!("hsma(subtype={subtype})"),
                offset,
                needed,
                available,
            }),
        }
    }

    fn validated_child_len(header: &HsmaHeader, start_pos: u64) -> BinResult<u64> {
        let total_size = header.effective_total_size();
        let header_size_u64 = u64::from(header.header_size);
        total_size
            .checked_sub(header_size_u64)
            .ok_or_else(|| binrw::Error::Custom {
                pos: start_pos,
                err: Box::new(MusicDbError::InvalidHeaderSize {
                    section: "hsma.total_size",
                    header_size: header.header_size,
                    min_size: u32::try_from(total_size).unwrap_or(u32::MAX),
                }),
            })
    }

    /// Reads an `HsmaSection` directly from an in-memory byte slice cursor without copying the
    /// child payload into a temporary `Vec<u8>` for parsed sections.
    pub(crate) fn read_filtered_slice<F>(
        cur: &mut Cursor<&[u8]>,
        include_kind: &F,
    ) -> BinResult<Self>
    where
        F: Fn(SectionKind) -> bool,
    {
        let start_pos = cur.position();
        let header = HsmaHeader::read_le(cur)?;
        let section_kind = header.section_kind;
        let kind = header.kind();
        let child_pos = cur.position();
        let child_len_u64 = Self::validated_child_len(&header, start_pos)?;

        let raw_bytes = *cur.get_ref();
        let total_len_u64 = u64::try_from(raw_bytes.len()).unwrap_or(u64::MAX);
        let remaining = total_len_u64.saturating_sub(child_pos);
        let make_trunc = || Self::truncated_err(section_kind, child_pos, child_len_u64, remaining);
        if child_len_u64 > remaining {
            return Err(make_trunc());
        }

        let child_start = usize::try_from(child_pos).map_err(|_| make_trunc())?;
        let child_len = usize::try_from(child_len_u64).map_err(|_| make_trunc())?;
        let child_end = child_start.checked_add(child_len).ok_or_else(make_trunc)?;
        let child_slice = raw_bytes.get(child_start..child_end).ok_or_else(make_trunc)?;

        cur.set_position(child_pos.saturating_add(child_len_u64));

        if !include_kind(kind) {
            return Ok(Self {
                header,
                child: HsmaChild::Skipped {
                    kind,
                    raw_bytes: child_slice.to_vec(),
                },
            });
        }

        Self::parse_child_slice(header, start_pos, child_slice)
    }

    /// Reads an `HsmaSection` from `reader`, parsing its child section when `include_kind(header.kind())`
    /// returns `true`, or preserving the child bytes inside [`HsmaChild::Skipped`] when `false`.
    pub(crate) fn read_filtered<R, F>(reader: &mut R, include_kind: &F) -> BinResult<Self>
    where
        R: Read + Seek,
        F: Fn(SectionKind) -> bool,
    {
        let start_pos = reader.stream_position()?;
        let header = HsmaHeader::read_le(reader)?;
        let section_kind = header.section_kind;
        let kind = header.kind();
        let child_pos = reader.stream_position()?;
        let child_len_u64 = Self::validated_child_len(&header, start_pos)?;

        let remaining = remaining_stream_bytes(reader)?;
        let make_trunc = || Self::truncated_err(section_kind, child_pos, child_len_u64, remaining);
        if child_len_u64 > remaining {
            return Err(make_trunc());
        }

        let child_len = usize::try_from(child_len_u64).map_err(|_| make_trunc())?;
        let mut child_bytes = vec![0u8; child_len];
        reader.read_exact(&mut child_bytes)?;

        if !include_kind(kind) {
            return Ok(Self {
                header,
                child: HsmaChild::Skipped {
                    kind,
                    raw_bytes: child_bytes,
                },
            });
        }

        Self::parse_child_slice(header, start_pos, &child_bytes)
    }

    fn parse_child_slice(
        header: HsmaHeader,
        start_pos: u64,
        child_slice: &[u8],
    ) -> BinResult<Self> {
        let subtype = header.section_kind;
        let kind = header.kind();
        let total_size = header.effective_total_size();
        let header_size_u64 = u64::from(header.header_size);
        let child_len_u64 = u64::try_from(child_slice.len()).unwrap_or(u64::MAX);
        let expected_end = start_pos.saturating_add(total_size);

        let child_pos = start_pos.saturating_add(header_size_u64);
        let mut cur = Cursor::new(child_slice);
        let Some(child) = Self::parse_known_child(kind, child_slice, child_pos, &mut cur)? else {
            let mut sig = [0u8; 4];
            if let Some(prefix) = child_slice.get(0..4) {
                sig.copy_from_slice(prefix);
            }
            return Ok(Self {
                header,
                child: HsmaChild::Unknown {
                    kind,
                    signature: sig,
                    raw_bytes: child_slice.to_vec(),
                },
            });
        };

        // Ensure the parsed child consumed every single byte of `child_slice`!
        let consumed = cur.position();
        if consumed != child_len_u64 {
            let actual = child_pos.saturating_add(consumed);
            return Err(binrw::Error::Custom {
                pos: actual,
                err: Box::new(MusicDbError::SectionBoundaryMismatch {
                    section: format!("hsma(subtype={subtype})"),
                    expected: expected_end,
                    actual,
                }),
            });
        }

        Ok(Self { header, child })
    }

    const fn expected_child_magic_and_min_len(
        kind: SectionKind,
    ) -> Option<(&'static [u8; 4], usize)> {
        match kind {
            SectionKind::InnerHfma => Some((b"hfma", 160)),
            SectionKind::LibraryMaster => Some((b"plma", 160)),
            SectionKind::AlbumList => Some((b"lama", 12)),
            SectionKind::ArtistList => Some((b"lAma", 12)),
            SectionKind::TrackList => Some((b"ltma", 12)),
            SectionKind::PlaylistList => Some((b"lPma", 12)),
            SectionKind::PendingCloudDeletions => Some((b"DCma", 12)),
            SectionKind::SocialProfileList => Some((b"Lsma", 12)),
            SectionKind::Padding => Some((b"LPma", 8)),
            SectionKind::Trailer | SectionKind::Unknown(_) => None,
        }
    }

    fn parse_known_child(
        kind: SectionKind,
        child_bytes: &[u8],
        child_pos: u64,
        cur: &mut Cursor<&[u8]>,
    ) -> BinResult<Option<HsmaChild>> {
        let Some((expected_magic, min_len)) = Self::expected_child_magic_and_min_len(kind) else {
            return Ok(None);
        };
        let first_four = child_bytes.get(0..4);
        if child_bytes.len() < min_len
            && (child_bytes.len() < 4 || first_four == Some(expected_magic.as_slice()))
        {
            return Err(Self::truncated_err(
                u32::from(kind),
                child_pos,
                u64::try_from(min_len).unwrap_or(u64::MAX),
                u64::try_from(child_bytes.len()).unwrap_or(u64::MAX),
            ));
        }
        if first_four != Some(expected_magic.as_slice()) {
            return Ok(None);
        }
        let parsed = match kind {
            SectionKind::InnerHfma => HsmaChild::InnerHfma(HfmaHeader::read_le(cur)?),
            SectionKind::LibraryMaster => {
                HsmaChild::LibraryMaster(LibraryMasterSection::read_le(cur)?)
            }
            SectionKind::AlbumList => HsmaChild::AlbumList(AlbumListSection::read_le(cur)?),
            SectionKind::ArtistList => HsmaChild::ArtistList(ArtistListSection::read_le(cur)?),
            SectionKind::TrackList => HsmaChild::TrackList(TrackListSection::read_le(cur)?),
            SectionKind::PlaylistList => {
                HsmaChild::PlaylistList(PlaylistListSection::read_le(cur)?)
            }
            SectionKind::PendingCloudDeletions => {
                HsmaChild::PendingCloudDeletions(CloudDeletionListSection::read_le(cur)?)
            }
            SectionKind::SocialProfileList => {
                HsmaChild::SocialProfileList(SocialProfileListSection::read_le(cur)?)
            }
            SectionKind::Padding => HsmaChild::Padding(PaddingSection::read_le(cur)?),
            SectionKind::Trailer | SectionKind::Unknown(_) => return Ok(None),
        };
        Ok(Some(parsed))
    }
}

impl BinRead for HsmaSection {
    type Args<'a> = ();

    fn read_options<R: Read + Seek>(
        reader: &mut R,
        _endian: Endian,
        _args: Self::Args<'_>,
    ) -> BinResult<Self> {
        Self::read_filtered(reader, &|_| true)
    }
}

impl BinWrite for HsmaSection {
    type Args<'a> = ();

    fn write_options<W: Write + Seek>(
        &self,
        writer: &mut W,
        _endian: Endian,
        _args: Self::Args<'_>,
    ) -> BinResult<()> {
        self.header.write_le(writer)?;
        match &self.child {
            HsmaChild::InnerHfma(h) => h.write_le(writer)?,
            HsmaChild::LibraryMaster(p) => p.write_le(writer)?,
            HsmaChild::AlbumList(l) => l.write_le(writer)?,
            HsmaChild::ArtistList(l) => l.write_le(writer)?,
            HsmaChild::TrackList(l) => l.write_le(writer)?,
            HsmaChild::PlaylistList(l) => l.write_le(writer)?,
            HsmaChild::PendingCloudDeletions(d) => d.write_le(writer)?,
            HsmaChild::SocialProfileList(s) => s.write_le(writer)?,
            HsmaChild::Padding(p) => p.write_le(writer)?,
            HsmaChild::Unknown { raw_bytes, .. } | HsmaChild::Skipped { raw_bytes, .. } => {
                writer.write_all(raw_bytes)?;
            }
        }
        Ok(())
    }
}

impl VisitUnknowns for HsmaSection {
    fn visit_unknowns<V: UnknownVisitor>(&self, ctx: UnknownContext, visitor: &mut V) {
        let hsma_ctx = ctx.with_section(UnknownSection::Hsma);
        self.header.visit_unknowns(hsma_ctx, visitor);
        let child_ctx = hsma_ctx.with_subcontext(None);
        match &self.child {
            HsmaChild::InnerHfma(inner) => {
                inner.visit_unknowns(child_ctx.with_section(UnknownSection::HfmaInner), visitor);
            }
            HsmaChild::LibraryMaster(plma) => plma.visit_unknowns(child_ctx, visitor),
            HsmaChild::AlbumList(lama) => lama.visit_unknowns(child_ctx, visitor),
            HsmaChild::ArtistList(artists) => artists.visit_unknowns(child_ctx, visitor),
            HsmaChild::TrackList(ltma) => ltma.visit_unknowns(child_ctx, visitor),
            HsmaChild::PlaylistList(playlists) => playlists.visit_unknowns(child_ctx, visitor),
            HsmaChild::PendingCloudDeletions(dcma) => dcma.visit_unknowns(child_ctx, visitor),
            HsmaChild::SocialProfileList(lsma) => lsma.visit_unknowns(child_ctx, visitor),
            HsmaChild::Padding(pad) => pad.visit_unknowns(child_ctx, visitor),
            HsmaChild::Unknown {
                kind,
                signature,
                raw_bytes,
            } => {
                visitor.visit_unknown_hsma(
                    hsma_ctx,
                    self.header.section_kind,
                    *kind,
                    *signature,
                    raw_bytes,
                );
            }
            HsmaChild::Skipped { .. } => {}
        }
    }
}

/// Complete Layer-1 Raw AST of a `.musicdb` file.
/// Preserves 100% of bytes for lossless round-tripping and unknown-byte analysis.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct RawLibraryFile {
    /// Outer uncompressed `hfma` envelope header.
    pub outer_header: HfmaHeader,
    /// Sequence of `hsma` major sections inside the decrypted + decompressed payload.
    pub sections: Vec<HsmaSection>,
    /// Any trailing bytes after the last `hsma` section (e.g. `ssma` EOF padding if outside `hsma`).
    pub trailing_bytes: Unknown<Vec<u8>>,
}

impl RawLibraryFile {
    /// Resolves a `.musicdb` / `.tvdb` file path, `.musiclibrary` / `.tvlibrary` bundle directory,
    /// or parent folder containing one to the underlying database file path.
    #[must_use]
    pub fn resolve_musicdb_path(path: impl AsRef<Path>) -> std::path::PathBuf {
        let p = path.as_ref();
        if p.is_dir()
            && let Some(db_file) = find_library_db_file(p)
        {
            return db_file;
        }
        p.to_path_buf()
    }

    /// Reads only the uncompressed 160-byte outer `hfma` header from disk in O(1) without decrypting or decompressing the library payload.
    ///
    /// # Errors
    /// Returns [`MusicDbError`] if the file cannot be opened or does not contain a valid `hfma` header.
    pub fn read_outer_header(path: impl AsRef<Path>) -> Result<HfmaHeader> {
        let mdb_path = Self::resolve_musicdb_path(path);
        let mut file = std::fs::File::open(mdb_path)?;
        let header = HfmaHeader::read_le(&mut file)?;
        Ok(header)
    }

    /// Parses a `.musicdb` file (or `.musiclibrary` bundle directory) from disk, decrypting and decompressing automatically.
    ///
    /// # Errors
    /// Returns [`MusicDbError`] if reading, decrypting, decompressing, or parsing fails.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let mdb_path = Self::resolve_musicdb_path(path);
        let raw_bytes = load_raw_musicdb(mdb_path)?;
        Self::from_raw_bytes(&raw_bytes)
    }

    /// Parses only selected `hsma` section kinds from a `.musicdb` file (or `.musiclibrary` bundle),
    /// storing unselected sections as [`HsmaChild::Skipped`] so serialization remains 100% lossless.
    ///
    /// # Examples
    /// ```no_run
    /// use musicdb::sections::HsmaChild;
    /// use musicdb::{RawLibraryFile, SectionKind};
    ///
    /// # fn main() -> musicdb::Result<()> {
    /// let raw = RawLibraryFile::open_filtered("Library.musiclibrary", |kind| {
    ///     !matches!(kind, SectionKind::TrackList | SectionKind::PlaylistList)
    /// })?;
    ///
    /// for sec in &raw.sections {
    ///     if let HsmaChild::Skipped { kind, raw_bytes } = &sec.child {
    ///         println!("skipped {kind}: {} bytes", raw_bytes.len());
    ///     }
    /// }
    ///
    /// let round_trip = raw.to_raw_bytes()?;
    /// # let _ = round_trip;
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    /// Returns [`MusicDbError`] if reading, decrypting, decompressing, or parsing fails.
    pub fn open_filtered<F>(path: impl AsRef<Path>, include_kind: F) -> Result<Self>
    where
        F: Fn(SectionKind) -> bool,
    {
        let mdb_path = Self::resolve_musicdb_path(path);
        let raw_bytes = load_raw_musicdb(mdb_path)?;
        Self::from_raw_bytes_filtered(&raw_bytes, include_kind)
    }

    /// Decrypts, decompresses, and parses an encrypted `.musicdb` file from in-memory bytes.
    ///
    /// This is the in-memory counterpart to [`Self::open`] and the inverse of
    /// [`Self::to_encrypted_bytes`].
    ///
    /// # Errors
    /// Returns [`MusicDbError`] if decrypting, decompressing, or parsing fails.
    pub fn from_encrypted_bytes(encrypted_bytes: &[u8]) -> Result<Self> {
        Self::from_encrypted_bytes_filtered(encrypted_bytes, |_| true)
    }

    /// Decrypts, decompresses, and parses only selected `hsma` section kinds from an encrypted
    /// `.musicdb` file in memory, storing unselected sections as [`HsmaChild::Skipped`] so
    /// serialization remains 100% lossless.
    ///
    /// # Errors
    /// Returns [`MusicDbError`] if decrypting, decompressing, or parsing fails.
    pub fn from_encrypted_bytes_filtered<F>(encrypted_bytes: &[u8], include_kind: F) -> Result<Self>
    where
        F: Fn(SectionKind) -> bool,
    {
        let raw_bytes = decrypt_and_decompress_bytes(encrypted_bytes, DEFAULT_MUSICDB_KEY)?;
        Self::from_raw_bytes_filtered(&raw_bytes, include_kind)
    }

    /// Parses already-decrypted and decompressed raw `.musicdb` bytes.
    ///
    /// # Errors
    /// Returns [`MusicDbError`] if the binary structure is malformed or truncated.
    pub fn from_raw_bytes(raw_bytes: &[u8]) -> Result<Self> {
        Self::from_raw_bytes_filtered(raw_bytes, |_| true)
    }

    /// Parses already-decrypted and decompressed raw `.musicdb` bytes, storing `hsma` sections where
    /// `include_kind(kind)` is `false` as [`HsmaChild::Skipped`] so round-tripping stays lossless.
    ///
    /// # Examples
    /// ```no_run
    /// use musicdb::sections::HsmaChild;
    /// use musicdb::{RawLibraryFile, SectionKind};
    ///
    /// # fn main() -> musicdb::Result<()> {
    /// let decrypted_bytes: Vec<u8> = Vec::new();
    /// let raw = RawLibraryFile::from_raw_bytes_filtered(&decrypted_bytes, |kind| {
    ///     !matches!(kind, SectionKind::TrackList | SectionKind::PlaylistList)
    /// })?;
    ///
    /// for sec in &raw.sections {
    ///     if let HsmaChild::Skipped { kind, raw_bytes } = &sec.child {
    ///         println!("skipped {kind}: {} bytes", raw_bytes.len());
    ///     }
    /// }
    ///
    /// let round_trip = raw.to_raw_bytes()?;
    /// # let _ = round_trip;
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    /// Returns [`MusicDbError`] if any header or section boundary is malformed or truncated.
    pub fn from_raw_bytes_filtered<F>(raw_bytes: &[u8], include_kind: F) -> Result<Self>
    where
        F: Fn(SectionKind) -> bool,
    {
        let mut cur = Cursor::new(raw_bytes);
        let outer_header = HfmaHeader::read_le(&mut cur)?;

        let mut sections = Vec::new();
        while let Ok(pos) = usize::try_from(cur.position()) {
            let Some(next_four) = raw_bytes.get(pos..pos.saturating_add(4)) else {
                break;
            };
            if next_four == b"hsma" {
                let hsma = HsmaSection::read_filtered_slice(&mut cur, &include_kind)?;
                sections.push(hsma);
            } else {
                break;
            }
        }

        let pos = usize::try_from(cur.position()).unwrap_or(raw_bytes.len());
        let trailing_bytes = Unknown::new(raw_bytes.get(pos..).unwrap_or_default().to_vec());

        Ok(Self {
            outer_header,
            sections,
            trailing_bytes,
        })
    }

    /// Validates internal binary framing sizes and child counts against the exact bytes that
    /// [`Self::to_raw_bytes`] would emit.
    ///
    /// Returns an empty `Vec` when every framing header (`hfma`, `hsma`, list headers, item
    /// headers, `boma`, `BomaStringSection`, `ipfa`/`IPfa`, `SLst`, `SmartPlaylistRule`, `dCma`,
    /// `LPma`) matches its serialized size and child count. Does **not** check
    /// `outer_header.file_size` or `outer_header.file_size_mirror` (which store the encrypted and
    /// compressed disk size and are updated by [`Self::to_encrypted_bytes`]).
    ///
    /// This check is intentionally opt-in: [`Self::to_raw_bytes`] and [`Self::to_encrypted_bytes`]
    /// remain verbatim so lossless round-tripping and deliberate malformed-input testing still work.
    ///
    /// # Examples
    /// ```
    /// use musicdb::RawLibraryFile;
    ///
    /// let mut raw = RawLibraryFile::from_raw_bytes(&{
    ///     let mut bytes = Vec::new();
    ///     bytes.extend_from_slice(b"hfma");
    ///     bytes.extend_from_slice(&160u32.to_le_bytes());
    ///     bytes.resize(160, 0);
    ///     bytes
    /// })
    /// .expect("parse minimal header");
    /// assert!(raw.validate_framing().is_empty());
    ///
    /// raw.outer_header.hsma_count = 1;
    /// let issues = raw.validate_framing();
    /// assert_eq!(issues.len(), 1);
    /// assert_eq!(issues[0].field, "hsma_count");
    /// ```
    #[must_use]
    pub fn validate_framing(&self) -> Vec<FramingIssue> {
        validate::validate_raw_library(self)
    }

    /// Serializes the `RawLibraryFile` back into raw (uncompressed, unencrypted) bytes.
    ///
    /// Intended primarily for byte-for-byte lossless round-trip verification and synthetic
    /// fixtures. Framing sizes, item counts, and raw string byte buffers are written verbatim
    /// without recomputation; see the [module-level caveats](crate::sections#serialization--mutation-caveats)
    /// before serializing a manually modified tree.
    ///
    /// # Errors
    /// Returns [`MusicDbError`] if binary serialization fails.
    pub fn to_raw_bytes(&self) -> Result<Vec<u8>> {
        const MAX_PREALLOC_BYTES: usize = 512 * 1024 * 1024;
        let mut estimated = usize::try_from(self.outer_header.header_size)
            .unwrap_or(0)
            .saturating_add(self.trailing_bytes.len());
        for section in &self.sections {
            let sec_len = usize::try_from(section.header.effective_total_size()).unwrap_or(0);
            estimated = estimated.saturating_add(sec_len);
        }
        let mut cur = Cursor::new(Vec::with_capacity(estimated.min(MAX_PREALLOC_BYTES)));
        self.outer_header.write_le(&mut cur)?;
        for section in &self.sections {
            section.write_le(&mut cur)?;
        }
        cur.write_all(&self.trailing_bytes)?;
        Ok(cur.into_inner())
    }

    /// Serializes, compresses (zlib), and encrypts (AES-128-ECB) back into `.musicdb` disk format.
    ///
    /// Note that `compress_and_encrypt_bytes` updates the outer `hfma` `file_size` envelope, but
    /// inner section framing sizes, counts, and raw string buffers are written verbatim; see the
    /// [module-level caveats](crate::sections#serialization--mutation-caveats) before feeding
    /// hand-modified libraries to Apple Music.
    ///
    /// # Errors
    /// Returns [`MusicDbError`] if binary serialization, compression, or encryption fails.
    pub fn to_encrypted_bytes(&self) -> Result<Vec<u8>> {
        let raw = self.to_raw_bytes()?;
        compress_and_encrypt_bytes(&raw, DEFAULT_MUSICDB_KEY)
    }

    /// Serializes this Layer-1 [`RawLibraryFile`] AST into pretty-printed JSON.
    ///
    /// **Unstable format:** The JSON layout mirrors the internal binary AST (`hfma` / `hsma` /
    /// `boma` / `Unknown<T>`) and will evolve as additional unknown wire fields are decoded.
    /// All raw byte buffers and `Unknown` byte regions serialize as compact lowercase hex strings
    /// so `RawLibraryFile::from_json_str(&raw.to_json_pretty()?)?.to_raw_bytes()?` remains
    /// byte-for-byte lossless. For a stable, relational JSON schema matching SQLite, use
    /// [`crate::Library::to_export_json_pretty`].
    ///
    /// # Errors
    /// Returns [`MusicDbError::Json`] if JSON serialization fails.
    #[cfg(feature = "json")]
    pub fn to_json_pretty(&self) -> Result<String> {
        Ok(serde_json::to_string_pretty(self)?)
    }

    /// Serializes this Layer-1 [`RawLibraryFile`] AST into compact single-line JSON.
    ///
    /// **Unstable format:** Mirrors internal Layer-1 wire structures; see [`Self::to_json_pretty`].
    ///
    /// # Errors
    /// Returns [`MusicDbError::Json`] if JSON serialization fails.
    #[cfg(feature = "json")]
    pub fn to_json_compact(&self) -> Result<String> {
        Ok(serde_json::to_string(self)?)
    }

    /// Deserializes a Layer-1 [`RawLibraryFile`] AST from JSON previously produced by
    /// [`Self::to_json_pretty`] or [`Self::to_json_compact`].
    ///
    /// **Unstable format:** Expects the exact Layer-1 schema of this crate version.
    ///
    /// # Errors
    /// Returns [`MusicDbError::Json`] if the JSON is malformed or does not match the Layer-1 AST.
    #[cfg(feature = "json")]
    pub fn from_json_str(json: &str) -> Result<Self> {
        Ok(serde_json::from_str(json)?)
    }

    /// Exports this Layer-1 [`RawLibraryFile`] AST as pretty-printed JSON to `path` atomically.
    ///
    /// **Unstable format:** Mirrors internal Layer-1 wire structures; see [`Self::to_json_pretty`].
    ///
    /// # Errors
    /// Returns [`MusicDbError`] if JSON serialization or atomic file replacement fails.
    #[cfg(feature = "json")]
    pub fn export_json(&self, path: impl AsRef<Path>) -> Result<()> {
        let json = self.to_json_pretty()?;
        crate::export::write_file_atomic(path.as_ref(), json.as_bytes(), "raw_library.json")
    }
}

impl VisitUnknowns for RawLibraryFile {
    fn visit_unknowns<V: UnknownVisitor>(&self, _ctx: UnknownContext, visitor: &mut V) {
        self.outer_header
            .visit_unknowns(UnknownContext::for_section(UnknownSection::HfmaOuter), visitor);
        for (index, section) in self.sections.iter().enumerate() {
            let hsma_ctx = UnknownContext::for_section(UnknownSection::Hsma).with_subcontext(Some(
                UnknownSubcontext::Hsma {
                    index,
                    kind: section.header.kind(),
                },
            ));
            section.visit_unknowns(hsma_ctx, visitor);
        }
        visit_unknowns!(
            visitor,
            UnknownContext::for_section(UnknownSection::File),
            [(tail: self.trailing_bytes, 0)]
        );
    }
}

/// Locates `Library.musicdb` or `Library.tvdb` inside `dir` when `dir` is either a
/// `.musiclibrary` / `.tvlibrary` bundle itself or a parent directory containing one.
pub(crate) fn find_library_db_file(dir: &Path) -> Option<std::path::PathBuf> {
    if !dir.is_dir() {
        return None;
    }
    for db_name in ["Library.musicdb", "Library.tvdb"] {
        let direct = dir.join(db_name);
        if direct.is_file() {
            return Some(direct);
        }
    }

    let well_known = [
        (dir.join("Apple Music Library.musiclibrary"), "Library.musicdb"),
        (dir.join("Music Library.musiclibrary"), "Library.musicdb"),
        (
            dir.join("Apple Music").join("Apple Music Library.musiclibrary"),
            "Library.musicdb",
        ),
        (dir.join("Music").join("Music Library.musiclibrary"), "Library.musicdb"),
        (dir.join("Apple TV Library.tvlibrary"), "Library.tvdb"),
        (dir.join("TV Library.tvlibrary"), "Library.tvdb"),
        (dir.join("Apple TV").join("Apple TV Library.tvlibrary"), "Library.tvdb"),
        (dir.join("TV").join("TV Library.tvlibrary"), "Library.tvdb"),
    ];
    for (candidate, db_name) in well_known {
        let db = candidate.join(db_name);
        if db.is_file() {
            return Some(db);
        }
    }

    // Best-effort scan of direct subdirectories (ignoring symlinks and unreadable entries)
    // to find a `.musiclibrary` or `.tvlibrary` bundle when a wrapper/snapshot directory is passed.
    let entries = std::fs::read_dir(dir).ok()?;
    let mut subdirs = Vec::new();
    for entry_res in entries {
        if let Ok(entry) = entry_res
            && entry.file_type().is_ok_and(|ft| ft.is_dir())
        {
            subdirs.push(entry.path());
        }
    }
    subdirs.sort();

    for subdir in &subdirs {
        match subdir.extension().and_then(|e| e.to_str()) {
            Some("musiclibrary") if subdir.join("Library.musicdb").is_file() => {
                return Some(subdir.join("Library.musicdb"));
            }
            Some("tvlibrary") if subdir.join("Library.tvdb").is_file() => {
                return Some(subdir.join("Library.tvdb"));
            }
            _ => {}
        }
    }
    for subdir in subdirs {
        let name = subdir.file_name().and_then(|s| s.to_str()).unwrap_or("");
        if matches!(name, "Previous Libraries" | "Media" | "Media.localized") {
            continue;
        }
        for db_name in ["Library.musicdb", "Library.tvdb"] {
            let db = subdir.join(db_name);
            if db.is_file() {
                return Some(db);
            }
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synthetic_hsma_bytes(subtype: u32, payload: &[u8]) -> Vec<u8> {
        let header_size = 24u32;
        let total_size = header_size + u32::try_from(payload.len()).expect("payload fits in u32");
        let raw = RawLibraryFile {
            outer_header: HfmaHeader {
                header_size: 160,
                major_version: 21,
                minor_version: 1,
                ..Default::default()
            },
            sections: vec![HsmaSection {
                header: HsmaHeader {
                    header_size,
                    total_size,
                    section_kind: subtype,
                    total_size_64: 0,
                    unk_24_end: Unknown::new(Vec::new()),
                },
                child: HsmaChild::Unknown {
                    kind: SectionKind::from(subtype),
                    signature: [0; 4],
                    raw_bytes: payload.to_vec(),
                },
            }],
            trailing_bytes: Unknown::new(Vec::new()),
        };
        raw.to_raw_bytes().expect("serialize synthetic raw")
    }

    #[test]
    fn filtered_parsing_produces_skipped_with_section_kind_and_round_trips() {
        for (subtype, expected_kind, payload) in [
            (10, SectionKind::Trailer, b"SIG1payload".as_slice()),
            (99, SectionKind::Unknown(99), b"XYZ9extra".as_slice()),
        ] {
            let bytes = synthetic_hsma_bytes(subtype, payload);
            let parsed =
                RawLibraryFile::from_raw_bytes_filtered(&bytes, |_| false).expect("filtered parse");
            assert_eq!(parsed.sections.len(), 1);
            assert_eq!(
                parsed.sections[0].child,
                HsmaChild::Skipped {
                    kind: expected_kind,
                    raw_bytes: payload.to_vec(),
                }
            );
            assert_eq!(parsed.to_raw_bytes().expect("round-trip"), bytes);
        }
    }

    #[test]
    fn unfiltered_parsing_produces_unknown_with_section_kind_and_round_trips() {
        for (subtype, expected_kind, payload, expected_sig) in [
            (10, SectionKind::Trailer, b"TRLR1234".as_slice(), *b"TRLR"),
            (99, SectionKind::Unknown(99), b"FOO!".as_slice(), *b"FOO!"),
        ] {
            let bytes = synthetic_hsma_bytes(subtype, payload);
            let parsed = RawLibraryFile::from_raw_bytes(&bytes).expect("unfiltered parse");
            assert_eq!(parsed.sections.len(), 1);
            assert_eq!(
                parsed.sections[0].child,
                HsmaChild::Unknown {
                    kind: expected_kind,
                    signature: expected_sig,
                    raw_bytes: payload.to_vec(),
                }
            );
            assert_eq!(parsed.to_raw_bytes().expect("round-trip"), bytes);
        }
    }

    #[test]
    fn from_encrypted_bytes_rejects_malformed_input() {
        assert!(RawLibraryFile::from_encrypted_bytes(&[]).is_err());
        assert!(RawLibraryFile::from_encrypted_bytes(b"hfma").is_err());
        assert!(RawLibraryFile::from_encrypted_bytes_filtered(b"bad!", |_| true).is_err());
    }

    #[cfg(feature = "serde")]
    #[test]
    fn hsma_child_unknown_and_skipped_serde_round_trip() {
        let cases = [
            HsmaChild::Skipped {
                kind: SectionKind::Trailer,
                raw_bytes: vec![1, 2, 3, 4],
            },
            HsmaChild::Skipped {
                kind: SectionKind::Unknown(99),
                raw_bytes: vec![5, 6],
            },
            HsmaChild::Unknown {
                kind: SectionKind::Trailer,
                signature: *b"TRLR",
                raw_bytes: vec![0x54, 0x52, 0x4c, 0x52, 9],
            },
            HsmaChild::Unknown {
                kind: SectionKind::Unknown(99),
                signature: *b"ABCD",
                raw_bytes: vec![0x41, 0x42, 0x43, 0x44],
            },
        ];

        for child in cases {
            let json = serde_json::to_string(&child).expect("serialize HsmaChild");
            let val: serde_json::Value = serde_json::from_str(&json).expect("parse HsmaChild JSON");
            // Verify raw byte buffers serialize as compact lowercase hex strings, not int arrays.
            match &val {
                serde_json::Value::Object(map) => {
                    let inner = map
                        .values()
                        .next()
                        .and_then(serde_json::Value::as_object)
                        .expect("externally tagged HsmaChild variant object");
                    assert!(
                        inner["raw_bytes"].is_string(),
                        "raw_bytes must serialize as hex string, got {val}"
                    );
                    if let Some(sig) = inner.get("signature") {
                        assert!(
                            sig.is_string(),
                            "signature must serialize as hex string, got {val}"
                        );
                    }
                }
                other => panic!("expected object, got {other}"),
            }
            let back: HsmaChild = serde_json::from_str(&json).expect("deserialize HsmaChild");
            assert_eq!(back, child);
        }

        // Fixed-length hex adapter rejects wrong-length strings cleanly without panicking.
        let bad_sig_json =
            r#"{"Unknown":{"kind":"Trailer","signature":"dead","raw_bytes":"0102"}}"#;
        assert!(serde_json::from_str::<HsmaChild>(bad_sig_json).is_err());
        let bad_hex_json = r#"{"Skipped":{"kind":"Trailer","raw_bytes":"zzzz"}}"#;
        assert!(serde_json::from_str::<HsmaChild>(bad_hex_json).is_err());
    }
}
