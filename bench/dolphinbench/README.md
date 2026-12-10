# DolphinBench retrieval proxy

`run.py` scores bettermemory's retrieval against DolphinBench's own evidence labels
(each test's `load_bearing_facts` -> each fact's `source_session_ids`). It is **not**
the DolphinBench agent accuracy score, which needs an agent harness, a model budget and
the upstream runner. See the docstring in `run.py` for the full protocol.

Data is fetched at run time from github.com/mem0ai/dolphinbench (Apache-2.0) at a pinned
commit, sparse (`registry/`, `tests/`), into `~/.cache/bettermemory-bench/dolphinbench`.
Nothing from upstream is committed.

    uv run python bench/dolphinbench/run.py --persona morgan --limit 20   # sample
    uv run python bench/dolphinbench/run.py                               # all 600 tests

Results land in `results/`; a file named `sample-*` covers a subset only.

## Results (pinned upstream 81cb6f84, 2026-12-10)

Full 600 tests, macro recall of evidence sessions (ceiling in brackets):
R@1 17.1% [87.6%], R@3 33.6% [99.8%], R@5 39.7% [100%], R@10 51.6% [100%].

The release has no question-type label, so `breakdown.py` slices by persona,
number of evidence sessions, first expected action, and evidence age; see
`results/full-600-2026-12-10-breakdown.md`. Retrieval falls off with more evidence
sessions (R@5 43.5% for one, 19.5% for three or more) and with age (R@5 30.1% when
the oldest evidence is 3+ years before the task, 49.2% under six months).
