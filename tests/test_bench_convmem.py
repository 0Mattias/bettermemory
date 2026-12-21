"""Loader and wiring tests for bench/convmem/run.py (LoCoMo and BEAM).

The corpora are not committed (LoCoMo is CC BY-NC 4.0, BEAM ships as
Parquet), so these run on tiny inline fixtures in each upstream's shape.
What is pinned: evidence ids map to the right sessions, adversarial
questions stay out by default, and the scorer is LongMemEval's own.
"""

from __future__ import annotations

import importlib.util
import json
import sys
from pathlib import Path
from types import ModuleType

_RUN = Path(__file__).resolve().parent.parent / "bench" / "convmem" / "run.py"


def _mod() -> ModuleType:
    spec = importlib.util.spec_from_file_location("bench_convmem_run", _RUN)
    assert spec and spec.loader
    mod = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = mod
    spec.loader.exec_module(mod)
    return mod


run = _mod()


def test_evidence_sessions_dedups_and_splits_malformed_ids() -> None:
    assert run.evidence_sessions(["D1:3", "D4:12", "D1:5"]) == ["D1", "D4"]
    assert run.evidence_sessions(["D8:6; D9:17"]) == ["D8", "D9"]
    assert run.evidence_sessions([]) == []


def _locomo(tmp_path: Path) -> Path:
    sample = {
        "sample_id": "conv-1",
        "conversation": {
            "speaker_a": "Ana",
            "speaker_b": "Bo",
            "session_1_date_time": "1:56 pm on 8 May, 2023",
            "session_1": [
                {"speaker": "Ana", "dia_id": "D1:1", "text": "I adopted a cat."},
                {"speaker": "Bo", "dia_id": "D1:2", "text": "What is its name?"},
            ],
            "session_2_date_time": "10:00 am on 20 May, 2023",
            "session_2": [
                {
                    "speaker": "Ana",
                    "dia_id": "D2:1",
                    "text": "Look at this",
                    "blip_caption": "a photo of a cat",
                },
            ],
        },
        "qa": [
            {
                "question": "Which cat did Ana adopt?",
                "answer": "cat",
                "evidence": ["D1:1"],
                "category": 4,
            },
            {"question": "Dog name?", "evidence": ["D2:1"], "category": 5},
        ],
    }
    path = tmp_path / "locomo10.json"
    path.write_text(json.dumps([sample]), encoding="utf-8")
    return path


def test_locomo_loader_shape_and_adversarial_filter(tmp_path: Path) -> None:
    convs = run.load_locomo(_locomo(tmp_path), include_adversarial=False)
    (c,) = convs
    assert c["session_ids"] == ["D1", "D2"]
    assert c["sessions"][0][0] == {"role": "user", "content": "Ana: I adopted a cat."}
    assert c["sessions"][0][1]["role"] == "assistant"
    assert "[shared an image: a photo of a cat]" in c["sessions"][1][0]["content"]
    assert c["dates"][0].startswith("2023/05/08")
    assert c["question_date"].startswith("2023/05/20")
    assert [q["answer_session_ids"] for q in c["questions"]] == [["D1"]]
    assert c["questions"][0]["question_type"] == "single-hop"
    with_adv = run.load_locomo(_locomo(tmp_path), include_adversarial=True)
    assert [q["question_type"] for q in with_adv[0]["questions"]] == [
        "single-hop",
        "adversarial",
    ]


def test_beam_loader_maps_message_ids_to_batches(tmp_path: Path) -> None:
    conv = {
        "conversation_id": "7",
        "batches": [
            [
                {
                    "id": 0,
                    "role": "user",
                    "content": "hi",
                    "time_anchor": "March-01-2024",
                },
                {"id": 1, "role": "assistant", "content": "hello", "time_anchor": None},
            ],
            [
                {
                    "id": 2,
                    "role": "user",
                    "content": "deadline is Friday",
                    "time_anchor": None,
                }
            ],
        ],
        "questions": [
            {
                "question_id": "q0",
                "category": "information_extraction",
                "question": "When is the deadline?",
                "source_chat_ids": [2, 0],
            },
            {
                "question_id": "q1",
                "category": "abstention",
                "question": "What car?",
                "source_chat_ids": [],
            },
        ],
    }
    path = tmp_path / "100K.json"
    path.write_text(json.dumps([conv]), encoding="utf-8")
    (c,) = run.load_beam(path)
    assert c["session_ids"] == ["B0", "B1"]
    assert c["questions"][0]["answer_session_ids"] == ["B1", "B0"]
    assert c["questions"][1]["answer_session_ids"] == []
    assert c["dates"][0].startswith("2024/03/01")


def test_end_to_end_on_fixture_skips_unlabelled_questions(tmp_path: Path) -> None:
    convs = run.load_locomo(_locomo(tmp_path), include_adversarial=False)
    convs[0]["questions"].append(
        {
            "question_id": "x",
            "question_type": "single-hop",
            "question": "anything",
            "answer_session_ids": [],
        }
    )
    res, skipped = run.run(convs, arm="lexical", limit=0, progress=False)
    assert skipped == 1
    assert res.n == 1
    out = run.summary(res, skipped, {"dataset": "fixture"})
    assert out["n_scored"] == 1
    assert out["recall_macro"]["10"] == 1.0  # only two sessions exist


def test_scorer_is_longmemevals() -> None:
    # The comparability claim in the module docstring rests on this.
    assert run.lme.K_VALUES == (1, 5, 10)
    assert run.lme.ArmResult.__module__ == "bench_longmemeval_run"
