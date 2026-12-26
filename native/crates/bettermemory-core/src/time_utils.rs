//! `time_utils.py`'s two optional-value helpers, and the `timestamp()`
//! of an aware datetime. `parse_event_ts` and
//! `isoformat_utc` are [`crate::datetime::parse_event_ts`] and
//! [`DateTime::isoformat_utc`].

use crate::datetime::{ymd_to_ord, DateTime};
use crate::search::num::int_true_div;

/// `isoformat_utc_optional(dt)`: None for None, else `isoformat_utc`.
pub fn isoformat_utc_optional(dt: Option<&DateTime>) -> Option<String> {
    dt.map(DateTime::isoformat_utc)
}

/// `ensure_utc(dt)`: a naive value stamped UTC
/// (`replace(tzinfo=timezone.utc)`), an aware one and None as given.
pub fn ensure_utc(dt: Option<DateTime>) -> Option<DateTime> {
    dt.map(DateTime::assume_utc)
}

/// `dt.timestamp()` of an aware datetime: the microseconds since the epoch
/// divided by 10**6 with one correct rounding, as CPython's
/// `timedelta.total_seconds` divides. None for a naive one, which the
/// reference reads as the machine's local time; that reading is not
/// ported.
pub fn timestamp(dt: &DateTime) -> Option<f64> {
    let epoch = i128::from(ymd_to_ord(1970, 1, 1) - 1) * 86_400_000_000;
    Some(int_true_div(dt.instant_us()? - epoch, 1_000_000))
}
