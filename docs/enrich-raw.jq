# Enrich `musicdb dump-raw` JSON in place using `musicdb dump-raw --symbols`.
#
# Generic, data-driven walker: every field name and lookup table comes from
# `--symbols`, and every untouched field (raw_bytes, raw_string_bytes, unk_*,
# etc.) passes through unchanged. Always writes to stdout (never overwrites).
#
# Usage:
#   musicdb dump-raw Library.musicdb \
#     | jq --argjson sym "$(musicdb dump-raw --symbols)" -f docs/enrich-raw.jq \
#     | fx
#
#   # Or without a repo checkout (script embedded in the binary):
#   musicdb dump-raw Library.musicdb \
#     | jq --argjson sym "$(musicdb dump-raw --symbols)" \
#          "$(musicdb dump-raw --jq-enrichment-script)" \
#     | fx
#
#   # Also accepts --slurpfile sym symbols.json (or <(musicdb dump-raw --symbols)).

def sym:
  if ($sym | type) == "array" then $sym[0] else $sym end;

def hex_digits: "0123456789ABCDEF";

def to_hex($width):
  if (type != "number") or (. < 0) then
    tostring
  elif . == 0 then
    "0x" + ("0" * $width)
  else
    [while(. > 0; (. / 16) | floor) | hex_digits[(. % 16):((. % 16) + 1)]]
    | reverse
    | join("")
    | if length < $width then ("0" * ($width - length)) + . else . end
    | "0x" + .
  end;

def format_bitflags($table; $width):
  . as $v
  | ($table | map(select(.is_single_bit))) as $bits
  | ($bits | map(select(((($v / .bits) | floor) % 2) == 1))) as $matched
  | ($matched | map(.bits) | add // 0) as $known_mask
  | ($v - $known_mask) as $unknown
  | (($matched | map(.name))
      + (if $unknown > 0 then ["UNKNOWN(" + ($unknown | to_hex($width)) + ")"] else [] end)) as $names
  | "\($v | to_hex($width)) [\($names | join(", "))] [\($v)]";

def apply_rule($s; $r):
  if (has($r.field) and (.[$r.field] | type == "number")
      and ($r.when_has == null or has($r.when_has))) then
    .[$r.field] as $v
    | (
        if $r.kind == "enum" then
          $s.enums[$r.table][$v | tostring]
          // "\($v | to_hex($r.hex_width)) Unknown [\($v)]"
        elif $r.kind == "pair_enum" then
          (.[$r.pair_with] // 0) as $p
          | $s.enums[$r.table]["\($v):\($p)"]
            // "\($v | to_hex($r.hex_width)) Unknown [\($v), \($r.pair_with)=\($p)]"
        elif $r.kind == "bitflags" then
          (if $r.enum_table != null then $s.enums[$r.enum_table][$v | tostring] else null end)
          // ($v | format_bitflags($s.bitflags[$r.table]; $r.hex_width))
        else
          $v
        end
      ) as $formatted
    | if $r.promote then
        { ($r.field): $formatted } + del(.[$r.field])
      else
        .[$r.field] = $formatted
      end
  else
    .
  end;

sym as $s
| walk(
    if type == "object" then
      reduce $s.field_rules[] as $r (.; apply_rule($s; $r))
    else
      .
    end
  )
