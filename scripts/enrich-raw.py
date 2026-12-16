# /// script
# requires-python = ">=3.15"
# dependencies = []
# ///
"""Enrich `musicdb dump-raw` JSON in place using `musicdb dump-raw --symbols`.

Generic, data-driven walker: every field name and lookup table comes from
`--symbols`, and every untouched field (`raw_bytes`, `raw_string_bytes`,
`unk_*`, etc.) passes through unchanged. Requires explicit `-i/--input` or
`--stdin` and explicit `-o/--output` or `--stdout`, and refuses to overwrite
any existing output file.

Usage:
  # Piped:
  musicdb dump-raw Library.musicdb \
    | uv run scripts/enrich-raw.py --symbols <(musicdb dump-raw --symbols) --stdin --stdout

  # Standalone files (refuses to clobber existing output):
  uv run scripts/enrich-raw.py --symbols symbols.json -i raw.json -o raw_enriched.json

  # Without a repo checkout (script embedded in the binary via `musicdb scripts`):
  musicdb scripts enrich-raw.py -o enrich-raw.py
  musicdb dump-raw Library.musicdb \
    | uv run enrich-raw.py --symbols <(musicdb dump-raw --symbols) --stdin --stdout
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path
from typing import Any


def to_hex(value: Any, width: int) -> str:
    if isinstance(value, bool) or not isinstance(value, int) or value < 0:
        return str(value)
    return f"0x{value:0{width}X}"


def format_bitflags(table: list[dict[str, Any]], value: int, width: int) -> str:
    names: list[str] = []
    known_mask = 0
    for entry in table:
        if not entry.get("is_single_bit"):
            continue
        bits = int(entry["bits"])
        if value >= 0 and (value & bits) == bits:
            names.append(entry["name"])
            known_mask |= bits
    unknown = value - known_mask
    if unknown > 0:
        names.append(f"UNKNOWN({to_hex(unknown, width)})")
    return f"{to_hex(value, width)} [{', '.join(names)}] [{value}]"


def apply_rule(
    obj: dict[str, Any], sym: dict[str, Any], rule: dict[str, Any]
) -> dict[str, Any]:
    field = rule["field"]
    if field not in obj:
        return obj
    value = obj[field]
    if isinstance(value, bool) or not isinstance(value, int):
        return obj
    kind = rule["kind"]
    table_name = rule.get("table", field)
    width = int(rule["hex_width"])

    if kind == "enum":
        formatted = sym["enums"][table_name].get(
            str(value), f"{to_hex(value, width)} Unknown [{value}]"
        )
    elif kind == "pair_enum":
        pair_key = rule["pair_with"]
        pair_val = obj.get(pair_key, 0)
        formatted = sym["enums"][table_name].get(
            f"{value}:{pair_val}",
            f"{to_hex(value, width)} Unknown [{value}, {pair_key}={pair_val}]",
        )
    elif kind == "bitflags":
        enum_table = rule.get("enum_table")
        exact = (
            sym["enums"][enum_table].get(str(value))
            if enum_table is not None
            else None
        )
        formatted = (
            exact
            if exact is not None
            else format_bitflags(sym["bitflags"][table_name], value, width)
        )
    else:
        return obj

    out = dict(obj)
    out[field] = formatted
    return out


def walk_enrich(node: Any, sym: dict[str, Any]) -> Any:
    if isinstance(node, list):
        return [walk_enrich(item, sym) for item in node]
    if isinstance(node, dict):
        out: dict[str, Any] = {k: walk_enrich(v, sym) for k, v in node.items()}
        for rule in sym["field_rules"]:
            out = apply_rule(out, sym, rule)
        return out
    return node


def parse_args(argv: list[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Enrich `musicdb dump-raw` JSON in place using `musicdb dump-raw --symbols`."
    )
    sym_group = parser.add_mutually_exclusive_group(required=True)
    sym_group.add_argument(
        "--symbols",
        type=Path,
        help="Path to JSON emitted by `musicdb dump-raw --symbols`",
    )
    sym_group.add_argument(
        "--symbols-json",
        help="Inline JSON string emitted by `musicdb dump-raw --symbols`",
    )
    in_group = parser.add_mutually_exclusive_group(required=True)
    in_group.add_argument(
        "-i",
        "--input",
        type=Path,
        help="Path to `musicdb dump-raw` JSON file",
    )
    in_group.add_argument(
        "--stdin",
        action="store_true",
        help="Read `musicdb dump-raw` JSON from stdin (for pipes)",
    )

    out_group = parser.add_mutually_exclusive_group(required=True)
    out_group.add_argument(
        "-o",
        "--output",
        type=Path,
        help="Write enriched JSON to a new file (refuses to overwrite existing files)",
    )
    out_group.add_argument(
        "--stdout",
        action="store_true",
        help="Write enriched JSON to stdout (for pipes)",
    )

    parser.add_argument(
        "--compact",
        action="store_true",
        help="Emit compact single-line JSON instead of pretty-printed JSON",
    )
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(sys.argv[1:] if argv is None else argv)
    if args.output is not None and (args.output.exists() or args.output.is_symlink()):
        print(
            f"error: refusing to overwrite existing path: {args.output}",
            file=sys.stderr,
        )
        return 2

    if args.symbols is not None:
        sym = json.loads(args.symbols.read_text(encoding="utf-8"))
    else:
        sym = json.loads(args.symbols_json)

    if args.input is not None:
        raw = json.loads(args.input.read_text(encoding="utf-8"))
    else:
        raw = json.load(sys.stdin)

    enriched = walk_enrich(raw, sym)
    if args.compact:
        rendered = json.dumps(enriched, separators=(",", ":"), ensure_ascii=False)
    else:
        rendered = json.dumps(enriched, indent=2, ensure_ascii=False)

    if args.output is not None:
        try:
            with args.output.open("x", encoding="utf-8") as fh:
                fh.write(rendered + "\n")
        except FileExistsError:
            print(
                f"error: refusing to overwrite existing path: {args.output}",
                file=sys.stderr,
            )
            return 2
    else:
        sys.stdout.write(rendered + "\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
