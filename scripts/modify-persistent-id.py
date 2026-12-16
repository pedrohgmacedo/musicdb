# /// script
# requires-python = ">=3.15"
# dependencies = []
# ///
"""[EXPERIMENTAL] Rewrite the Library Persistent ID in `musicdb dump-raw` JSON.

Updates every known Library Persistent ID mirror inside a Layer-1 JSON AST
emitted by `musicdb dump-raw`:
  1. `outer_header.library_persistent_id` (`hfma[48..56]`)
  2. `outer_header.itunes_library_persistent_id` (`hfma[108..116]`, only if non-zero
     and equal to the old `outer_header.library_persistent_id`)
  3. `sections[*].child.InnerHfma.library_persistent_id` (and `itunes_library_persistent_id`
     under the same rule)
  4. `sections[*].child.LibraryMaster.header.library_persistent_id` (`plma[58..66]`)
     and `library_persistent_id_2` (`plma[92..100]`, only if non-zero)
  5. `sections[*].child.LibraryMaster.bomas[*]` with `subtype == 0x01FF` (`511`,
     44-byte `Unknown.raw_bytes`: LE `u64` at `8..16`, plus `16..24` only if non-zero)

Because the ID is a fixed-width 64-bit integer, framing sizes do not change.
Always work on a backup, and run the same pipeline on `Library Preferences.musicdb`
if modifying a `.musiclibrary` bundle.

Usage:
  # Standalone files (refuses to clobber existing output):
  uv run scripts/modify-persistent-id.py --id 0123456789ABCDEF -i raw.json -o modified.json

  # Piped with `musicdb dump-raw` and `musicdb ingest-raw`:
  musicdb dump-raw Library.musicdb \
    | uv run scripts/modify-persistent-id.py --id 0123456789ABCDEF --stdin --stdout \
    | musicdb ingest-raw --stdin --encrypt -o Library.modified.musicdb
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path
from typing import Any

BOMA_SUBTYPE_LIBRARY_PERSISTENT_ID_REF = 0x01FF
BOMA_01FF_BYTE_LEN = 44
BOMA_01FF_PREFIX = bytes.fromhex("0100000000000000")
MAX_U64 = (1 << 64) - 1


def parse_persistent_id(raw: str) -> int:
    text = raw.strip()
    if text.startswith(("0x", "0X")):
        text = text[2:]
    if not text or len(text) > 16:
        raise argparse.ArgumentTypeError(
            f"expected 1..16 hexadecimal digits for 64-bit Persistent ID, got {raw!r}"
        )
    try:
        value = int(text, 16)
    except ValueError as err:
        raise argparse.ArgumentTypeError(
            f"invalid hexadecimal Persistent ID {raw!r}"
        ) from err
    if value <= 0 or value > MAX_U64:
        raise argparse.ArgumentTypeError(
            f"Persistent ID must be a non-zero 64-bit unsigned integer, got {raw!r}"
        )
    return value


def require_u64(obj: dict[str, Any], key: str, path: str) -> int:
    if key not in obj:
        raise ValueError(f"missing expected field `{path}.{key}`")
    val = obj[key]
    if isinstance(val, bool) or not isinstance(val, int) or val < 0 or val > MAX_U64:
        raise ValueError(
            f"expected u64 integer at `{path}.{key}`, got {type(val).__name__} ({val!r}); "
            "note: enriched JSON from enrich-raw.py/jq cannot be modified or ingested"
        )
    return val


def format_pid(value: int) -> str:
    return f"{value:016X}"


def update_boma_01ff(boma: dict[str, Any], new_id: int, path: str) -> list[str]:
    payload = boma.get("payload")
    if not isinstance(payload, dict) or "Unknown" not in payload:
        raise ValueError(
            f"unexpected payload shape at `{path}` (subtype 0x01FF); expected Unknown.raw_bytes"
        )
    unknown = payload["Unknown"]
    if not isinstance(unknown, dict) or not isinstance(unknown.get("raw_bytes"), str):
        raise ValueError(
            f"unexpected Unknown payload at `{path}`; expected hex string `raw_bytes`"
        )
    raw_hex: str = unknown["raw_bytes"]
    try:
        buf = bytearray(bytes.fromhex(raw_hex))
    except ValueError as err:
        raise ValueError(f"invalid hex in `{path}.payload.Unknown.raw_bytes`") from err

    if len(buf) != BOMA_01FF_BYTE_LEN or bytes(buf[0:8]) != BOMA_01FF_PREFIX:
        raise ValueError(
            f"unexpected 0x01FF payload layout at `{path}` "
            f"(len={len(buf)}, prefix={bytes(buf[0:8]).hex()}); refusing to corrupt bytes"
        )

    old_primary = int.from_bytes(buf[8:16], "little")
    old_secondary = int.from_bytes(buf[16:24], "little")
    new_bytes = new_id.to_bytes(8, "little")
    buf[8:16] = new_bytes
    updates = [f"{path}[8..16]: {format_pid(old_primary)} -> {format_pid(new_id)}"]
    if old_secondary != 0:
        buf[16:24] = new_bytes
        updates.append(
            f"{path}[16..24]: {format_pid(old_secondary)} -> {format_pid(new_id)}"
        )
    unknown["raw_bytes"] = buf.hex()
    return updates


def rewrite_library_persistent_id(doc: Any, new_id: int) -> list[str]:
    if not isinstance(doc, dict):
        raise ValueError("top-level JSON value must be an object (RawLibraryFile)")

    outer = doc.get("outer_header")
    if not isinstance(outer, dict):
        raise ValueError("missing or invalid `outer_header` object")

    old_outer_id = require_u64(outer, "library_persistent_id", "outer_header")
    old_outer_itunes = require_u64(outer, "itunes_library_persistent_id", "outer_header")
    updates: list[str] = []

    outer["library_persistent_id"] = new_id
    updates.append(
        f"outer_header.library_persistent_id: {format_pid(old_outer_id)} -> {format_pid(new_id)}"
    )
    if old_outer_itunes != 0 and old_outer_itunes == old_outer_id:
        outer["itunes_library_persistent_id"] = new_id
        updates.append(
            f"outer_header.itunes_library_persistent_id: "
            f"{format_pid(old_outer_itunes)} -> {format_pid(new_id)}"
        )

    sections = doc.get("sections")
    if not isinstance(sections, list):
        raise ValueError("missing or invalid `sections` array")

    for idx, sec in enumerate(sections):
        if not isinstance(sec, dict):
            raise ValueError(f"invalid section at `sections[{idx}]`")
        hdr = sec.get("header")
        if not isinstance(hdr, dict):
            raise ValueError(f"missing `sections[{idx}].header`")
        require_u64(hdr, "section_kind", f"sections[{idx}].header")

        child = sec.get("child")
        if not isinstance(child, dict):
            continue

        if "InnerHfma" in child:
            inner = child["InnerHfma"]
            if not isinstance(inner, dict):
                raise ValueError(f"invalid InnerHfma at `sections[{idx}].child.InnerHfma`")
            path = f"sections[{idx}].child.InnerHfma"
            old_inner_id = require_u64(inner, "library_persistent_id", path)
            old_inner_itunes = require_u64(inner, "itunes_library_persistent_id", path)
            inner["library_persistent_id"] = new_id
            updates.append(
                f"{path}.library_persistent_id: {format_pid(old_inner_id)} -> {format_pid(new_id)}"
            )
            if old_inner_itunes != 0 and old_inner_itunes == old_inner_id:
                inner["itunes_library_persistent_id"] = new_id
                updates.append(
                    f"{path}.itunes_library_persistent_id: "
                    f"{format_pid(old_inner_itunes)} -> {format_pid(new_id)}"
                )

        if "LibraryMaster" in child:
            plma = child["LibraryMaster"]
            if not isinstance(plma, dict) or not isinstance(plma.get("header"), dict):
                raise ValueError(
                    f"invalid LibraryMaster at `sections[{idx}].child.LibraryMaster`"
                )
            plma_hdr = plma["header"]
            path = f"sections[{idx}].child.LibraryMaster.header"
            old_plma_id = require_u64(plma_hdr, "library_persistent_id", path)
            old_plma_id_2 = require_u64(plma_hdr, "library_persistent_id_2", path)
            plma_hdr["library_persistent_id"] = new_id
            updates.append(
                f"{path}.library_persistent_id: {format_pid(old_plma_id)} -> {format_pid(new_id)}"
            )
            if old_plma_id_2 != 0:
                plma_hdr["library_persistent_id_2"] = new_id
                updates.append(
                    f"{path}.library_persistent_id_2: "
                    f"{format_pid(old_plma_id_2)} -> {format_pid(new_id)}"
                )

            bomas = plma.get("bomas")
            if isinstance(bomas, list):
                for b_idx, boma in enumerate(bomas):
                    if not isinstance(boma, dict):
                        continue
                    b_path = f"sections[{idx}].child.LibraryMaster.bomas[{b_idx}]"
                    subtype = require_u64(boma, "subtype", b_path)
                    if subtype == BOMA_SUBTYPE_LIBRARY_PERSISTENT_ID_REF:
                        updates.extend(update_boma_01ff(boma, new_id, b_path))

    return updates


def parse_args(argv: list[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="[EXPERIMENTAL] Rewrite the Library Persistent ID in `musicdb dump-raw` JSON."
    )
    parser.add_argument(
        "--id",
        required=True,
        type=parse_persistent_id,
        help="New 64-bit Library Persistent ID as 1..16 hex digits (optional 0x prefix)",
    )

    in_group = parser.add_mutually_exclusive_group(required=True)
    in_group.add_argument(
        "-i",
        "--input",
        type=Path,
        help="Path to unmodified `musicdb dump-raw` JSON file",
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
        help="Write modified JSON to a new file (refuses to overwrite existing files)",
    )
    out_group.add_argument(
        "--stdout",
        action="store_true",
        help="Write modified JSON to stdout (for pipes)",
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

    print(
        "Warning: modify-persistent-id.py is experimental. Always work on a backup, "
        "and update Library Preferences.musicdb as well when modifying a .musiclibrary bundle.",
        file=sys.stderr,
    )

    try:
        if args.input is not None:
            raw = json.loads(args.input.read_text(encoding="utf-8"))
        else:
            raw = json.load(sys.stdin)
    except (OSError, json.JSONDecodeError) as err:
        print(f"error: failed to read input JSON: {err}", file=sys.stderr)
        return 1

    try:
        updates = rewrite_library_persistent_id(raw, args.id)
    except ValueError as err:
        print(f"error: {err}", file=sys.stderr)
        return 1

    if args.compact:
        rendered = json.dumps(raw, separators=(",", ":"), ensure_ascii=False)
    else:
        rendered = json.dumps(raw, indent=2, ensure_ascii=False)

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
        except OSError as err:
            print(f"error: failed to write {args.output}: {err}", file=sys.stderr)
            return 1
    else:
        sys.stdout.write(rendered + "\n")

    print(
        f"Updated {len(updates)} Library Persistent ID field(s) to {format_pid(args.id)}:",
        file=sys.stderr,
    )
    for line in updates:
        print(f"  - {line}", file=sys.stderr)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
