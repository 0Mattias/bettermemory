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
