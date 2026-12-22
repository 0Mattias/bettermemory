//! Cases a plausible wrong port of unit health_recommend-1 fails: the kinds
//! out of order; a floor of three read as more than three, or a per-row
//! floor of one read as three; the count taken from the capped list; the
//! ids capped at another number; the cold bucket read by its rows and not
//! its total; the unread ids not deduplicated within a bucket, or
//! deduplicated by a set (order lost); a bucket of no unread skipped; the
//! causes sorted by count, by insertion or by UTF-16 unit, a zero-count
//! cause dropped, a cause kept per bucket and not added; a remedy for an
//! unknown cause; the trailing stop missing without remedies; a negative
//! total recommending; the total wrapped or checked in `i64`; and
//! `fix_typo_scopes` with ids or its scope joined past ten.

use bettermemory_core::datetime::DateTime;
use bettermemory_core::health_model::{
    ColdEndorsementMemories, CommitDriftDebt, CommitDriftRow, CrossRepoDrift, CrossRepoDriftGroup,
    HealthReport, MemoryStats, ProvenanceDebt, ProvenanceRow, Recommendation, RECOMMENDATION_KINDS,
};
use bettermemory_core::health_recommend::{
    compute_recommendations, recommend_unread, Error, UNREAD_REMEDIES,
};
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::unicode::{cps, to_string};

fn d1() -> DateTime {
    DateTime::new(2026, 3, 1, 12, 0, 0, 0, Some(0)).expect("a datetime")
}

fn report() -> HealthReport {
    HealthReport::new(d1(), 30, 0, 0, 0)
}

fn ids(prefix: &str, n: usize) -> Vec<PyStr> {
    (0..n).map(|j| cps(&format!("{prefix}{j}"))).collect()
}

fn texts(items: &[&str]) -> Vec<PyStr> {
    items.iter().map(|s| cps(s)).collect()
}

fn memories(ids: &[PyStr]) -> Vec<MemoryStats> {
    let rows = ids.iter().cloned();
    rows.map(|id| MemoryStats::new(id, vec![], vec![], d1(), d1()))
        .collect()
}

fn drift_rows(ids: &[PyStr]) -> Vec<CommitDriftRow> {
    let rows = ids.iter().cloned();
    rows.map(|id| CommitDriftRow::new(id, vec![], vec![], None, 0))
        .collect()
}

fn causes(items: &[(&str, i64)]) -> Vec<(PyStr, i64)> {
    items.iter().map(|(k, n)| (cps(k), *n)).collect()
}

fn debt(unread: i64, c: &[(&str, i64)], unread_ids: &[&str]) -> CommitDriftDebt {
    let mut d = CommitDriftDebt::new(None, None);
    d.unread = unread;
    d.unread_causes = causes(c);
    d.unread_ids = texts(unread_ids);
    d
}

fn group(unread: i64, c: &[(&str, i64)], unread_ids: &[&str]) -> CrossRepoDriftGroup {
    let mut g = CrossRepoDriftGroup::new(cps("r"), cps("/w"));
    g.unread = unread;
    g.unread_causes = causes(c);
    g.unread_ids = texts(unread_ids);
    g
}

fn with_groups(r: &mut HealthReport, groups: Vec<CrossRepoDriftGroup>) {
    r.cross_repo_drift = Some(CrossRepoDrift {
        groups,
        ..Default::default()
    });
}

fn text(s: &[u32]) -> String {
    to_string(s).expect("text without a surrogate")
}

fn kinds(recs: &[Recommendation]) -> Vec<String> {
    recs.iter().map(|r| text(&r.kind)).collect()
}

fn recs(r: &HealthReport) -> Vec<Recommendation> {
    compute_recommendations(r).expect("an answer")
}

fn only(r: &HealthReport) -> Recommendation {
    let mut got = recs(r);
    assert_eq!(got.len(), 1, "one recommendation: {:?}", kinds(&got));
    got.remove(0)
}

fn unread(r: &HealthReport) -> Option<Recommendation> {
    recommend_unread(r).expect("an answer")
}

/// The causes the unread summary names, the text between its parentheses.
fn named(r: &HealthReport) -> Vec<u32> {
    let s = unread(r).expect("an unread recommendation").summary;
    let open = s.iter().position(|&c| c == u32::from('(')).expect("(");
    let close = s.iter().rposition(|&c| c == u32::from(')')).expect(")");
    s[open + 1..close].to_vec()
}

fn every_kind() -> HealthReport {
    let mut r = report();
    r.dead_weight = memories(&ids("d", 3));
    r.contradicted = memories(&ids("c", 1));
    r.cold_endorsement_memories.total = 3;
    let mut d = debt(1, &[("timeout", 1)], &["u"]);
    d.total_drifted = 3;
    r.commit_drift_debt = Some(d);
    r.provenance = Some(ProvenanceDebt::new(vec![], 1));
    r.rare_scopes = texts(&["projets:x"]);
    r
}

#[test]
fn the_kinds_come_in_the_reference_order() {
    assert_eq!(kinds(&recs(&every_kind())), RECOMMENDATION_KINDS);
    assert!(
        recs(&report()).is_empty(),
        "a default report recommends nothing"
    );
}

#[test]
fn each_size_floor_fires_at_three_and_not_at_two() {
    for n in [2, 3] {
        let mut r = report();
        r.dead_weight = memories(&ids("d", n));
        r.cold_endorsement_memories.total = n as i64;
        let mut d = CommitDriftDebt::new(None, None);
        d.total_drifted = n as i64;
        r.commit_drift_debt = Some(d);
        let want: &[&str] = if n == 3 {
            &[
                "remove_dead_weight",
                "cleanup_cold_endorsements",
                "verify_drifted",
            ]
        } else {
            &[]
        };
        assert_eq!(kinds(&recs(&r)), want, "at {n}");
    }
}

#[test]
fn each_per_row_floor_fires_at_one() {
    let mut r = report();
    r.contradicted = memories(&ids("c", 1));
    r.provenance = Some(ProvenanceDebt::new(vec![], 1));
    r.rare_scopes = texts(&[""]);
    with_groups(&mut r, vec![group(1, &[], &[])]);
    let want = [
        "resolve_contradicted",
        "spot_check_unread",
        "review_unaccounted",
        "fix_typo_scopes",
    ];
    assert_eq!(kinds(&recs(&r)), want);
    r.provenance = Some(ProvenanceDebt::new(vec![], 0));
    assert!(!kinds(&recs(&r)).contains(&"review_unaccounted".to_owned()));
    r.provenance = Some(ProvenanceDebt::new(vec![], -1));
    assert!(!kinds(&recs(&r)).contains(&"review_unaccounted".to_owned()));
}

#[test]
fn the_count_is_the_buckets_and_the_ids_stop_at_ten() {
    let mut r = report();
    r.dead_weight = memories(&ids("d", 12));
    let got = only(&r);
    assert_eq!(got.count, 12);
    assert_eq!(got.memory_ids, ids("d", 10));
    for n in [9, 10, 11] {
        let mut r = report();
        r.contradicted = memories(&ids("c", n));
        let got = only(&r);
        assert_eq!(got.count, n as i64);
        assert_eq!(got.memory_ids, ids("c", n.min(10)), "of {n}");
    }
    let mut r = report();
    let mut p = ProvenanceDebt::new(vec![], 25);
    p.unaccounted = (0..12)
        .map(|j| ProvenanceRow {
            id: cps(&format!("p{j}")),
            scopes: vec![],
            summary: vec![],
            created: d1(),
        })
        .collect();
    r.provenance = Some(p);
    let got = only(&r);
    assert_eq!((got.count, got.memory_ids), (25, ids("p", 10)));
    let mut r = report();
    let mut d = CommitDriftDebt::new(None, None);
    d.total_drifted = 40;
    d.rows = drift_rows(&ids("r", 12));
    r.commit_drift_debt = Some(d);
    let got = only(&r);
    assert_eq!((got.count, got.memory_ids), (40, ids("r", 10)));
}

#[test]
fn the_cold_bucket_is_read_by_its_total() {
    let mut r = report();
    r.cold_endorsement_memories = ColdEndorsementMemories::new(5);
    r.cold_endorsement_memories.rows = memories(&ids("e", 5));
    r.cold_endorsement_memories.total = 2;
    assert!(recs(&r).is_empty(), "a total of two with five rows");
    r.cold_endorsement_memories.rows.clear();
    r.cold_endorsement_memories.total = 300;
    let got = only(&r);
    assert_eq!((got.count, got.memory_ids.len()), (300, 0));
    assert!(text(&got.summary).starts_with("300 memories crossed the retrieval floor (5+ "));
}

#[test]
fn unread_ids_are_deduplicated_in_order_within_and_across_buckets() {
    let mut r = report();
    r.commit_drift_debt = Some(debt(3, &[], &["c", "a", "c", "b", "a"]));
    with_groups(&mut r, vec![group(1, &[], &["b", "d", "c"])]);
    let want = texts(&["c", "a", "b", "d"]);
    assert_eq!(unread(&r).expect("one").memory_ids, want);
}

#[test]
fn unread_ids_stop_at_ten_distinct() {
    let mut r = report();
    let mut d = debt(30, &[], &[]);
    d.unread_ids = vec![cps("a"); 12];
    d.unread_ids.extend(ids("u", 15));
    r.commit_drift_debt = Some(d);
    let mut want = texts(&["a"]);
    want.extend(ids("u", 9));
    let got = unread(&r).expect("one");
    assert_eq!((got.count, got.memory_ids), (30, want));
}

#[test]
fn later_buckets_causes_count_after_ten_ids_are_taken() {
    let mut r = report();
    let first = ids("m", 10);
    let mut d = debt(10, &[], &[]);
    d.unread_ids = first.clone();
    r.commit_drift_debt = Some(d);
    let later = vec![
        group(1, &[("timeout", 1)], &["x"]),
        group(2, &[("shallow", 2)], &["y"]),
    ];
    with_groups(&mut r, later);
    let got = unread(&r).expect("one");
    assert_eq!((got.count, got.memory_ids), (13, first));
    assert_eq!(text(&named(&r)), "shallow 2, timeout 1");
    assert!(text(&got.action).ends_with("; timeout: run health again later."));
}

#[test]
fn a_bucket_of_no_unread_is_still_read() {
    let mut r = report();
    r.commit_drift_debt = Some(debt(0, &[("over_budget", 2)], &["z"]));
    with_groups(&mut r, vec![group(1, &[("timeout", 1)], &["x"])]);
    let got = unread(&r).expect("one");
    assert_eq!(got.count, 1);
    assert_eq!(got.memory_ids, texts(&["z", "x"]));
    assert_eq!(text(&named(&r)), "over_budget 2, timeout 1");
    assert!(text(&got.action).contains("over_budget: the re-stamp is the fix; timeout:"));
}

#[test]
fn causes_are_named_by_text_and_their_counts_added() {
    let mut r = report();
    let c = [("timeout", 2), ("error", 1), ("call_budget", 3)];
    r.commit_drift_debt = Some(debt(6, &c, &[]));
    with_groups(
        &mut r,
        vec![group(0, &[("timeout", 5), ("error", -1)], &[])],
    );
    assert_eq!(text(&named(&r)), "call_budget 3, error 0, timeout 7");
    let action = text(&unread(&r).expect("one").action);
    assert!(
        action.ends_with(
            "; call_budget: run health again; error: git log in the checkout shows why; \
timeout: run health again later."
        ),
        "{action}"
    );
}

#[test]
fn a_zero_or_negative_cause_count_is_kept() {
    let mut r = report();
    r.commit_drift_debt = Some(debt(1, &[("error", 0), ("shallow", -2)], &[]));
    assert_eq!(text(&named(&r)), "error 0, shallow -2");
    let action = text(&unread(&r).expect("one").action);
    assert!(action.contains("; error: git log in the checkout shows why; shallow:"));
}

#[test]
fn causes_sort_by_code_point_not_utf16() {
    let mut r = report();
    let c = [("\u{1f600}", 1), ("\u{ffff}", 1), ("", 1), ("Z", 1)];
    let mut d = debt(4, &c, &[]);
    d.unread_causes.push((vec![0xE9, 0xD800], 1));
    r.commit_drift_debt = Some(d);
    let mut want = cps(" 1, Z 1, ");
    want.extend([0xE9, 0xD800]);
    want.extend(cps(" 1, \u{ffff} 1, \u{1f600} 1"));
    assert_eq!(named(&r), want);
}

#[test]
fn only_known_causes_are_remedied_and_the_stop_stays() {
    let head =
        "Spot-check a claim of each, then memory_verify(id, verified_paths=[...]) stamps HEAD";
    let mut r = report();
    let c = [
        ("unconfirmed_cut", 1),
        ("Timeout", 1),
        ("timeout ", 1),
        ("erro", 1),
    ];
    r.commit_drift_debt = Some(debt(4, &c, &[]));
    assert_eq!(text(&unread(&r).expect("one").action), format!("{head}."));
    r.commit_drift_debt = Some(debt(1, &[], &["a"]));
    let got = unread(&r).expect("one");
    assert_eq!(text(&got.action), format!("{head}."));
    assert!(text(&got.summary).starts_with("1 memories' commit history was not read (), so"));
    let all: Vec<(&str, i64)> = UNREAD_REMEDIES.iter().rev().map(|(k, _)| (*k, 1)).collect();
    r.commit_drift_debt = Some(debt(5, &all, &[]));
    let remedies: Vec<&str> = UNREAD_REMEDIES.iter().map(|(_, v)| *v).collect();
    let want = format!("{head}; {}.", remedies.join("; "));
    assert_eq!(text(&unread(&r).expect("one").action), want);
}

#[test]
fn a_total_below_one_recommends_nothing() {
    let mut r = report();
    r.commit_drift_debt = Some(debt(2, &[("timeout", 2)], &["a"]));
    with_groups(&mut r, vec![group(-5, &[("error", 1)], &["b"])]);
    assert_eq!(unread(&r), None);
    with_groups(&mut r, vec![group(-2, &[], &[])]);
    assert_eq!(unread(&r), None, "a total of zero");
    with_groups(&mut r, vec![]);
    assert_eq!(unread(&r).expect("one").count, 2);
    r.commit_drift_debt = None;
    assert_eq!(unread(&r), None, "no bucket at all");
}

#[test]
fn the_total_is_summed_past_i64_and_declined_only_there() {
    let mut r = report();
    r.commit_drift_debt = Some(debt(i64::MAX, &[], &[]));
    with_groups(
        &mut r,
        vec![group(i64::MAX, &[], &[]), group(i64::MIN, &[], &[])],
    );
    assert_eq!(unread(&r).expect("one").count, i64::MAX - 1);
    with_groups(&mut r, vec![group(1, &[], &[])]);
    assert_eq!(recommend_unread(&r), Err(Error::NotPorted));
    assert_eq!(compute_recommendations(&r), Err(Error::NotPorted));
    with_groups(&mut r, vec![group(0, &[], &[])]);
    assert_eq!(unread(&r).expect("one").count, i64::MAX);
}

#[test]
fn a_cause_sum_past_i64_is_written_whole() {
    let mut r = report();
    let c = [("timeout", i64::MAX), ("error", i64::MIN)];
    r.commit_drift_debt = Some(debt(1, &c, &[]));
    with_groups(&mut r, vec![group(1, &c, &[])]);
    let want = "error -18446744073709551616, timeout 18446744073709551614";
    assert_eq!(text(&named(&r)), want);
    assert_eq!(unread(&r).expect("one").count, 2);
}

#[test]
fn typo_scopes_carry_no_ids_and_join_the_first_ten() {
    let mut r = report();
    r.rare_scopes = ids("s", 12);
    let got = only(&r);
    assert_eq!(got.count, 12);
    assert!(got.memory_ids.is_empty());
    let first: Vec<String> = (0..10).map(|j| format!("s{j}")).collect();
    assert_eq!(got.scope.map(|s| text(&s)), Some(first.join(", ")));
    r.rare_scopes = texts(&["", "a, b", ""]);
    assert_eq!(
        only(&r).scope.map(|s| text(&s)),
        Some(", a, b, ".to_owned())
    );
}

#[test]
fn every_text_is_the_references() {
    let got = recs(&every_kind());
    let summaries = [
        "3 memories are retrieved but never applied \u{2014} the ranker keeps surfacing them but \
they don't shape replies.",
        "1 memories carry an unresolved contradiction \u{2014} recorded as `contradicted` and not \
since updated or re-verified.",
        "3 memories crossed the retrieval floor (30+ retrievals) but were never explicitly \
endorsed \u{2014} the auto-applied pass has been closing the loop without the model \
deliberately reaching for them.",
        "3 memories anchored in this repo are behind HEAD \u{2014} verified before recent commits \
landed.",
        "1 memories' commit history was not read (timeout 1), so the commits since their verify \
are unknown and none reads as caught up.",
        "1 memories entered the store outside every recorded path: the event log covers their \
creation, nothing wrote them, nothing pulled them.",
        "1 singleton scopes look like typos of more common scopes.",
    ];
    let actions = [
        "memory_remove(id) the unhelpful ones; memory_record_use(applied) clears the rest.",
        "memory_update(id, content=...) the fact, then memory_verify(id) clears the flag.",
        "memory_record_use(applied) the useful ones; memory_remove the rest.",
        "memory_verify(id, verified_paths=[...]) where the claims hold; memory_update where the \
body must track the code.",
        "Spot-check a claim of each, then memory_verify(id, verified_paths=[...]) stamps HEAD; \
timeout: run health again later.",
        "memory_show(id) each. Keep one you recognise with \
memory_remove(id, restorable=True, reason=...) then \
memory_admin(action=\"restore\", id=...); remove the rest.",
        "memory_admin(action=\"rename_scope\", old_scope=..., new_scope=...) folds each into the \
intended scope.",
    ];
    for (j, r) in got.iter().enumerate() {
        assert_eq!(text(&r.summary), summaries[j], "{}", text(&r.kind));
        assert_eq!(text(&r.action), actions[j], "{}", text(&r.kind));
        let scoped = j == 6;
        assert_eq!(r.scope.is_some(), scoped, "{}", text(&r.kind));
    }
}
