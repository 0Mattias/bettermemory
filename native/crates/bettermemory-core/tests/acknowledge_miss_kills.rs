//! The bulk cutoff's spelling, which `live_tools.jsonl` masks as a time:
//! the offset read into UTC, a trailing `Z`, a fraction kept, a day's
//! slack past now, and the order the refusals are made in.

use bettermemory_core::datetime::DateTime;
use bettermemory_core::handlers::acknowledge_miss::canonical_cutoff;
use bettermemory_core::unicode::{cps, to_string};

fn cutoff(value: &str) -> Result<String, String> {
    let now = DateTime::from_isoformat(&cps("2026-03-01T12:00:00+00:00")).unwrap();
    canonical_cutoff(&cps(value), &now).map_err(|e| to_string(&e).unwrap())
}

#[test]
fn a_cutoff_is_spelled_in_utc() {
    for (value, want) in [
        ("2026-03-01T10:00:00+02:00", "2026-03-01T08:00:00Z"),
        (" 2026-03-01T10:00:00Z\n", "2026-03-01T10:00:00Z"),
        ("2026-03-01T10:00:00.5Z", "2026-03-01T10:00:00.500000Z"),
        ("2026-03-01T00:30:00+01:00", "2026-02-28T23:30:00Z"),
        // A day ahead is within the slack, and no further.
        ("2026-03-02T12:00:00Z", "2026-03-02T12:00:00Z"),
    ] {
        assert_eq!(cutoff(value).as_deref(), Ok(want), "{value:?}");
    }
}

#[test]
fn a_refusal_names_the_value_as_given() {
    for (value, want) in [
        (
            "2026-03-02T12:00:01Z",
            "`before` lies in the future: '2026-03-02T12:00:01Z'",
        ),
        (
            " 2026-03-01 ",
            "`before` needs an explicit UTC offset or a trailing Z: ' 2026-03-01 '",
        ),
        // Past the calendar is told before the future is.
        (
            "9999-12-31T23:00:00-02:00",
            "`before` lies outside the calendar once read in UTC: \
             '9999-12-31T23:00:00-02:00'; pick a time inside it",
        ),
        ("soon", "`before` is not ISO-8601: 'soon'"),
        ("\t", "`before` must be an ISO-8601 timestamp"),
    ] {
        assert_eq!(cutoff(value), Err(want.to_owned()), "{value:?}");
    }
}
