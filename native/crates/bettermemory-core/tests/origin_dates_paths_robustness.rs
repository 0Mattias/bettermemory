//! Hostile input for `origin_dates::paths`: very long logs and lines,
//! stamps past every integer width, thousands of pathspecs. No panic, and
//! the records framed and the lines read in time linear in the log.

mod timing;

use bettermemory_core::origin_dates::paths::{dated_sha, touching_records};
use bettermemory_core::origin_dates::{GitResult, OriginGit};
use bettermemory_core::origin_history::{log_stdin, LATEST};
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::unicode::cps;

const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

/// A runner that only counts the failures noted.
struct Quiet(i64);
impl OriginGit for Quiet {
    fn git(&mut self, _: &[u8], _: &[PyStr], _: f64, _: bool, _: bool) -> Option<PyStr> {
        None
    }
    fn git_result(&mut self, _: &[u8], _: &[PyStr], _: f64) -> Option<GitResult> {
        None
    }
    fn counts(&self) -> (i64, i64) {
        (0, 0)
    }
    fn note_failed(&mut self) {
        self.0 += 1;
    }
}

/// `n` records, every other one a merge with no names.
fn log(n: usize) -> PyStr {
    let mut out = String::new();
    for i in 0..n {
        out.push_str(&format!("\u{1}{i} {A}\n"));
        if i % 2 == 0 {
            out.push_str("dir/a.txt\nb.txt\n\n");
        }
    }
    cps(&out)
}

#[test]
fn long_logs_frame_in_linear_time() {
    let (small, large) = (log(20_000), log(200_000));
    let mut q = Quiet(0);
    let framed = touching_records(&mut q, &large).unwrap();
    assert_eq!(framed.iter().filter(|&&c| c == 0x0A).count(), 100_000 - 1);
    assert_eq!(q.0, 0);
    timing::grows_within(
        "touching_records",
        30,
        &mut || timing::once(|| touching_records(&mut Quiet(0), &small)),
        &mut || timing::once(|| touching_records(&mut Quiet(0), &large)),
    );
}

#[test]
fn a_long_line_before_any_mark_declines_at_once() {
    let mut raw = cps(&"x".repeat(1_000_000));
    raw.extend(log(10));
    let mut q = Quiet(0);
    assert_eq!(touching_records(&mut q, &raw), None);
    assert_eq!(q.0, 1);
    // A mark alone on a million lines frames to nothing.
    let marks = cps(&"\u{1}\n".repeat(1_000_000));
    assert_eq!(touching_records(&mut q, &marks), Some(Vec::new()));
}

#[test]
fn stamps_past_every_width_saturate() {
    for stamp in [
        "9223372036854775807",
        "9223372036854775808",
        "18446744073709551616",
        "340282366920938463463374607431768211456",
        &"9".repeat(1_000_000),
    ] {
        let (date, sha) = dated_sha(&cps(&format!("{stamp} {A}"))).unwrap();
        assert_eq!(date, LATEST, "{}", &stamp[..20.min(stamp.len())]);
        assert_eq!(sha, cps(A));
    }
    let zeros = format!("{}1 {A}", "0".repeat(1_000_000));
    assert_eq!(
        dated_sha(&cps(&zeros)).unwrap().0.isoformat(),
        "1970-01-01T00:00:01+00:00"
    );
    let spaces = format!(
        "{}1 {A}{}",
        " ".repeat(1_000_000),
        "\u{3000}".repeat(1_000_000)
    );
    assert!(dated_sha(&cps(&spaces)).is_some());
    assert_eq!(dated_sha(&cps(&"\u{10FFFF}".repeat(1_000_000))), None);
    timing::grows_within(
        "dated_sha",
        30,
        &mut || timing::once(|| dated_sha(&cps(&format!("{} {A}", "7".repeat(100_000))))),
        &mut || timing::once(|| dated_sha(&cps(&format!("{} {A}", "7".repeat(1_000_000))))),
    );
}

#[test]
fn thousands_of_pathspecs_go_on_standard_input() {
    let specs: Vec<PyStr> = (0..20_000)
        .map(|i| cps(&format!("dir/{i}/{}", "n".repeat(200))))
        .collect();
    let stdin = log_stdin(&[cps("HEAD")], &specs).unwrap();
    assert!(stdin.starts_with(b"HEAD\n--\ndir/0/"));
    assert_eq!(stdin.iter().filter(|&&b| b == b'\n').count(), 20_002);
}
