//! 32-bit Apple/Mac HFS+ epoch timestamp newtype (`seconds since 1904-01-01`).

use std::fmt;

use binrw::binrw;
use jiff::Timestamp;

/// Lower sentinel cutoff (values `< 86_400`, i.e., `1904-01-01` within +24h of `0`).
const LOWER_SENTINEL_CUTOFF: u32 = 86_400;

/// Upper underflow sentinel cutoff (values `> u32::MAX - 86_400`, i.e., within -24h of `0` mod `2^32`,
/// such as `0u32.wrapping_sub(3600) == 4_294_963_696` from DST shifts on unset local timestamps or `u32::MAX`).
const UPPER_UNDERFLOW_CUTOFF: u32 = u32::MAX - 86_400;

/// 32-bit unsigned Apple/Mac HFS+ timestamp (seconds since 1904-01-01 UTC/local).
///
/// Values within `±86_400` seconds of `0` mod `2^32` (`< 86_400` or `> u32::MAX - 86_400`) are
/// treated as non-timestamp sentinel/underflow values (such as `0` for unset, `2` on local
/// `date_cloud_synced`, `3600` / `4_294_963_696` from `±1h` DST shifts on unset `date_last_played`,
/// or `u32::MAX`) by [`AppleTimestamp::to_utc`] and [`AppleTimestamp::to_utc_with_offset`].
///
/// # Examples
/// ```
/// use musicdb::AppleTimestamp;
///
/// let unset = AppleTimestamp(0);
/// assert_eq!(unset.to_utc(), None);
/// assert_eq!(unset.to_string(), "0");
///
/// let sentinel = AppleTimestamp(2);
/// assert_eq!(sentinel.to_utc(), None);
///
/// let valid = AppleTimestamp(3_800_000_000);
/// assert!(valid.to_utc().is_some());
/// assert_eq!(valid.raw(), 3_800_000_000);
///
/// let AppleTimestamp(raw) = valid;
/// assert_eq!(raw, 3_800_000_000);
/// ```
#[binrw]
#[repr(transparent)]
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(transparent))]
pub struct AppleTimestamp(pub u32);

impl AppleTimestamp {
    /// Seconds between 1904-01-01 00:00:00 UTC (Apple/Mac HFS+ epoch) and 1970-01-01 00:00:00 UTC (Unix epoch).
    pub const UNIX_EPOCH_OFFSET: i64 = 2_082_844_800;

    /// Wraps a raw 32-bit Apple epoch timestamp.
    #[must_use]
    pub const fn new(raw: u32) -> Self {
        Self(raw)
    }

    /// Returns the underlying raw 32-bit timestamp value.
    #[must_use]
    pub const fn raw(self) -> u32 {
        self.0
    }

    /// Returns `true` if the raw timestamp is `0`.
    #[must_use]
    pub const fn is_zero(self) -> bool {
        self.0 == 0
    }

    /// Converts this timestamp to a UTC [`Timestamp`], returning `None` for `0` or sentinel/underflow
    /// values (`< 86_400` or `> u32::MAX - 86_400`).
    ///
    /// Use [`Self::to_utc_with_offset`] for fields that Apple Music stores in local wall-clock seconds
    /// (`TrackNumerics::date_added`, `TrackNumerics::date_modified`, `TrackPlaysSkips::date_last_played`,
    /// `TrackPlaysSkips::date_last_skipped`, `AlbumItemHeader::date_last_played`,
    /// `PlaylistItemHeader::date_created`, and `PlaylistItemHeader::date_modified`).
    #[must_use]
    pub fn to_utc(self) -> Option<Timestamp> {
        self.to_utc_with_offset(0)
    }

    /// Converts a local-epoch Apple timestamp (`utc_seconds + timezone_offset_seconds`) to a true UTC
    /// [`Timestamp`] by subtracting `timezone_offset_seconds` (from [`crate::sections::HfmaHeader::timezone_offset_seconds`]).
    ///
    /// Returns `None` for `0` or sentinel/underflow values (`< 86_400` or `> u32::MAX - 86_400`).
    ///
    /// # Examples
    /// ```
    /// use musicdb::AppleTimestamp;
    ///
    /// // 1970-01-01 15:00:00 local time in UTC-3 (-10_800s) is 1970-01-01 18:00:00Z
    /// let local_ts = AppleTimestamp::new(2_082_844_800 + 15 * 3600);
    /// let utc = local_ts.to_utc_with_offset(-10_800).unwrap();
    /// assert_eq!(utc.to_string(), "1970-01-01T18:00:00Z");
    /// ```
    #[must_use]
    pub fn to_utc_with_offset(self, timezone_offset_seconds: i32) -> Option<Timestamp> {
        if self.0 < LOWER_SENTINEL_CUTOFF || self.0 > UPPER_UNDERFLOW_CUTOFF {
            return None;
        }
        let unix_secs =
            i64::from(self.0) - Self::UNIX_EPOCH_OFFSET - i64::from(timezone_offset_seconds);
        Timestamp::from_second(unix_secs).ok()
    }

    /// Converts a release-date Apple UTC timestamp, unwrapping pre-1904 dates that underflowed
    /// modulo `2^32` (such as `1900-01-01T12:00:00Z` stored as `4_168_866_496` = `2036-02-07T18:28:16Z`)
    /// when `track_year` is in `1..1904` and the unwrapped UTC year matches `track_year`.
    ///
    /// Falls back to [`Self::to_utc`] for all `>= 1904` years (including genuine future releases)
    /// and whenever the unwrapped year does not match `track_year`.
    ///
    /// # Examples
    /// ```
    /// use musicdb::AppleTimestamp;
    ///
    /// // 1900-01-01T12:00:00Z underflows unsigned u32 Apple epoch to 4_168_866_496
    /// let wrapped = AppleTimestamp::new(4_168_866_496);
    /// assert_eq!(
    ///     wrapped.to_utc_release_for_year(1900).unwrap().to_string(),
    ///     "1900-01-01T12:00:00Z"
    /// );
    ///
    /// // Post-1904 years keep the standard unsigned interpretation
    /// assert_eq!(
    ///     wrapped.to_utc_release_for_year(2036).unwrap().to_string(),
    ///     "2036-02-07T18:28:16Z"
    /// );
    /// ```
    #[must_use]
    pub fn to_utc_release_for_year(self, track_year: u32) -> Option<Timestamp> {
        if self.0 < LOWER_SENTINEL_CUTOFF || self.0 > UPPER_UNDERFLOW_CUTOFF {
            return None;
        }
        if (1..1904).contains(&track_year) {
            let signed_apple_secs = i64::from(self.0) - (1i64 << 32);
            let unix_secs = signed_apple_secs - Self::UNIX_EPOCH_OFFSET;
            if let Ok(ts) = Timestamp::from_second(unix_secs) {
                let unwrapped_year = i32::from(jiff::tz::Offset::UTC.to_datetime(ts).year());
                if i32::try_from(track_year).ok() == Some(unwrapped_year) {
                    return Some(ts);
                }
            }
        }
        self.to_utc()
    }
}

impl From<u32> for AppleTimestamp {
    fn from(raw: u32) -> Self {
        Self(raw)
    }
}

impl From<AppleTimestamp> for u32 {
    fn from(ts: AppleTimestamp) -> Self {
        ts.0
    }
}

impl fmt::Display for AppleTimestamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(dt) = self.to_utc() {
            write!(f, "{dt}")
        } else if self.0 == 0 {
            f.write_str("0")
        } else {
            write!(f, "sentinel({})", self.0)
        }
    }
}

impl fmt::Debug for AppleTimestamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(dt) = self.to_utc() {
            write!(f, "AppleTimestamp({} /* {dt} */)", self.0)
        } else {
            write!(f, "AppleTimestamp({})", self.0)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use binrw::{BinRead, BinWrite};

    use super::*;

    #[test]
    fn apple_timestamp_conversions_and_formatting() {
        let zero = AppleTimestamp::default();
        assert!(zero.is_zero());
        assert_eq!(zero.raw(), 0);
        assert_eq!(zero.to_utc(), None);
        assert_eq!(zero.to_string(), "0");
        assert_eq!(format!("{zero:?}"), "AppleTimestamp(0)");

        let sentinel = AppleTimestamp::new(2);
        assert!(!sentinel.is_zero());
        assert_eq!(sentinel.raw(), 2);
        assert_eq!(sentinel.to_utc(), None);
        assert_eq!(sentinel.to_string(), "sentinel(2)");
        assert_eq!(format!("{sentinel:?}"), "AppleTimestamp(2)");

        let below_cutoff = AppleTimestamp::new(86_399);
        assert_eq!(below_cutoff.raw(), 86_399);
        assert_eq!(below_cutoff.to_utc(), None);
        assert_eq!(below_cutoff.to_string(), "sentinel(86399)");

        let at_cutoff = AppleTimestamp::new(86_400);
        let cutoff_dt = at_cutoff.to_utc().expect("86_400 must convert");
        assert_eq!(cutoff_dt.to_string(), "1904-01-02T00:00:00Z");
        assert_eq!(at_cutoff.to_string(), "1904-01-02T00:00:00Z");

        let max_valid_ts = AppleTimestamp::new(UPPER_UNDERFLOW_CUTOFF);
        assert_eq!(max_valid_ts.raw(), UPPER_UNDERFLOW_CUTOFF);
        assert!(max_valid_ts.to_utc().is_some());

        let max_sentinel = AppleTimestamp::new(u32::MAX);
        assert_eq!(max_sentinel.raw(), u32::MAX);
        assert_eq!(max_sentinel.to_utc(), None);
        assert_eq!(max_sentinel.to_string(), format!("sentinel({})", u32::MAX));

        let dst_underflow = AppleTimestamp::new(0u32.wrapping_sub(3600));
        assert_eq!(dst_underflow.to_utc(), None);
        assert_eq!(dst_underflow.to_utc_with_offset(-10_800), None);
        assert_eq!(dst_underflow.to_string(), "sentinel(4294963696)");

        let unix_epoch = AppleTimestamp::from(2_082_844_800u32);
        let dt = unix_epoch.to_utc().expect("Unix epoch must convert");
        assert_eq!(dt.as_second(), 0);
        assert_eq!(unix_epoch.raw(), 2_082_844_800);
        assert_eq!(u32::from(unix_epoch), 2_082_844_800);
        assert_eq!(unix_epoch.to_string(), "1970-01-01T00:00:00Z");
        assert_eq!(
            format!("{unix_epoch:?}"),
            "AppleTimestamp(2082844800 /* 1970-01-01T00:00:00Z */)"
        );
    }

    #[test]
    fn apple_timestamp_binrw_roundtrip() {
        let ts = AppleTimestamp::new(3_800_000_000);
        let mut le_buf = Vec::new();
        ts.write_le(&mut Cursor::new(&mut le_buf))
            .expect("write_le");
        assert_eq!(le_buf, 3_800_000_000u32.to_le_bytes());

        let parsed_le = AppleTimestamp::read_le(&mut Cursor::new(&le_buf)).expect("read_le");
        assert_eq!(parsed_le, ts);

        let mut be_buf = Vec::new();
        ts.write_be(&mut Cursor::new(&mut be_buf))
            .expect("write_be");
        assert_eq!(be_buf, 3_800_000_000u32.to_be_bytes());

        let parsed_be = AppleTimestamp::read_be(&mut Cursor::new(&be_buf)).expect("read_be");
        assert_eq!(parsed_be, ts);
    }

    #[cfg(feature = "serde")]
    #[test]
    fn apple_timestamp_serde_roundtrip() {
        let ts = AppleTimestamp::new(3_800_000_000);
        let json = serde_json::to_string(&ts).expect("serialize");
        assert_eq!(json, "3800000000");
        let parsed: AppleTimestamp = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(parsed, ts);
    }
}
