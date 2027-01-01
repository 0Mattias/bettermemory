"""`bettermemory review`: the store's own open questions, `conflicts` and
`standing` (`_curate`)."""

from __future__ import annotations

import argparse

from ._common import typed_id


def add_subparser(
    sub: argparse._SubParsersAction[argparse.ArgumentParser],
) -> argparse.ArgumentParser:
    """Register the ``review`` subparser and its commands."""
    help_text = (
        "What waits for a judgement. `review conflicts` lists the pairs of "
        "memories that may contradict each other and takes a verdict; `review "
        "standing` asks which memories are rules."
    )
    parser = sub.add_parser("review", help=help_text, description=help_text)
    review_sub = parser.add_subparsers(dest="review_cmd")

    _add_curation(review_sub)
    return parser


def _at_least_one(text: str) -> int:
    """An option's count (an argparse ``type``)."""
    try:
        value = int(text)
    except ValueError:
        raise argparse.ArgumentTypeError(f"not a whole number: {text!r}") from None
    if value < 1:
        raise argparse.ArgumentTypeError(f"N must be at least 1, got {value}")
    return value


def _add_curation(
    review_sub: argparse._SubParsersAction[argparse.ArgumentParser],
) -> None:
    """`review conflicts` and `review standing`."""
    text = (
        "List the pairs of memories that may contradict each other. --scan "
        "compares every memory first. --resolve ID with --verdict rules on one "
        "pair: contradiction links the two, compatible sets the pair aside."
    )
    pairs = review_sub.add_parser("conflicts", help=text, description=text)
    act = pairs.add_mutually_exclusive_group()
    act.add_argument(
        "--scan", action="store_true", help="Compare every memory, then list."
    )
    act.add_argument("--resolve", metavar="ID", help="The pair to rule on.")
    pairs.add_argument(
        "--verdict", choices=["contradiction", "compatible"], help="The ruling."
    )
    pairs.add_argument("--note", metavar="TEXT", help="Why, kept with the ruling.")
    pairs.add_argument(
        "--limit",
        type=_at_least_one,
        default=10,
        metavar="N",
        help="How many pairs to list. Default: 10.",
    )
    pairs.add_argument("--json", action="store_true", help="Emit JSON.")

    text = (
        "List this folder's memories that nobody has said are, or are not, rules "
        "for later sessions, and record answers. An answer that makes a memory a "
        "rule is given with the memory_update tool instead, which reads it "
        "against the rules in force."
    )
    rules = review_sub.add_parser("standing", help=text, description=text)
    rules.add_argument(
        "--answer",
        action="append",
        default=[],
        metavar="ID=P",
        help="How likely it is, from 0 to 1, that the memory is a rule. Repeatable.",
    )
    rules.add_argument(
        "--said",
        metavar="WORDS",
        help="The user's own words, for an answer that ends a rule.",
    )
    rules.add_argument("--json", action="store_true", help="Emit JSON.")


def run(
    args: argparse.Namespace,
    *,
    sub_parser: argparse.ArgumentParser,
) -> None:
    """Dispatch handler for ``bettermemory review ...``."""
    if args.review_cmd is None:
        sub_parser.print_help()
        raise SystemExit(2)
    if args.review_cmd == "conflicts":
        from ._curate import conflicts

        conflicts(
            scan=args.scan,
            resolve=args.resolve,
            verdict=args.verdict,
            note=args.note,
            limit=args.limit,
            json_out=args.json,
            parser=sub_parser,
        )
        return
    if args.review_cmd == "standing":
        from ._curate import standing

        standing(
            answers=_standing_answers(args.answer, parser=sub_parser),
            said=args.said,
            json_out=args.json,
            parser=sub_parser,
        )
        return
    sub_parser.error(f"unknown review subcommand: {args.review_cmd!r}")


def _standing_answers(
    given: list[str], *, parser: argparse.ArgumentParser
) -> dict[str, float]:
    """``ID=P`` pairs as a mapping; the body checks the id and the range."""
    answers: dict[str, float] = {}
    for pair in given:
        name, _, value = pair.partition("=")
        record = typed_id(name)
        if record in answers:
            parser.error(f"--answer names {record} twice")
        try:
            answers[record] = float(value)
        except ValueError:
            parser.error(f"--answer takes ID=P, P from 0 to 1, got {pair!r}")
    return answers
