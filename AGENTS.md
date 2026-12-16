# AGENTS.md — Engineering Guide for `musicdb`

Rules for every change in `musicdb` (human or AI). If a rule conflicts with an explicit user instruction, follow the user and state which rule you overrode.

## What we're building

A Rust library and CLI decoding Apple Music `.musiclibrary` bundles (`Library.musicdb` + `.plist` sidecars):

- **Library (`musicdb`)**: decrypts and parses the binary format into a lossless raw AST, then projects it into a clean domain model (`Library`, `Track`, `Album`, `Artist`, `Playlist`, …).
- **CLI (`musicdb`, `src/main.rs`)**: inspection, JSON/SQLite export, and reverse-engineering tools.

## Our three north stars

1. **Bulletproof against untrusted bytes.** Any length, count, offset, or size could be corrupt or adversarial. Malformed input always returns a clean `Err` — never a panic, abort, hang, or unbounded allocation.
2. **Byte-for-byte lossless round-trip.** `RawLibraryFile::from_raw_bytes(b)?.to_raw_bytes()? == b` for every file that parses. Preserve every undecoded byte (`unk_*`, `Unknown { raw_bytes }`) and prove round-trip fidelity with a test whenever parsing or serialization changes.
3. **Model the producer's engine, not the local sample.** We invert Apple's general-purpose C++ serializer across all users, platforms, locales, and library states within a format revision — plus explicit cross-revision migrations. Before any load-bearing `if`, constant, or fallback, ask: *"Would Apple's own parser do this, or am I hyperfitting our samples?"* Update the model honestly as evidence arrives — neither rationalizing contradictions nor eagerly demoting real fields without understanding what the producer does.

## Working in this codebase

- Apply the Boy Scout rule to everything you **write or touch** (older code predates this guide).
- One clear purpose per commit; propose unrelated large cleanups separately.

## Definition of done

Only call a task done after every applicable gate has run and passed; report blockers plainly.

### 1. Fast gate (before every code commit)

Mirrors `.github/workflows/ci.yml`:

```sh
cargo fmt --all
cargo clippy --all-targets --no-default-features -- -D warnings
cargo clippy --all-targets -- -D warnings
cargo clippy --all-targets --no-default-features --features serde -- -D warnings
cargo clippy --all-targets --all-features -- -D warnings
cargo test --no-default-features
cargo test --no-default-features --features serde
cargo test --no-default-features --features sqlite
cargo test --all-features
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --no-default-features
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features
```

### 2. Wire-format round-trip sweep (parser, crypto, or corpus changes)

Run **once in `--release`** when touching `src/sections/`, `src/crypto.rs`, parsing/crypto deps (`binrw`, `aes`, `cipher`, `flate2`), or adding `.musicdb` files to `corpus/`:

```sh
cargo test --release --test corpus -- --ignored
```

### 3. Semantic calibration (`musicdb sanity-check`)

Run the release binary on 2–3 representative libraries (`2024`, `2025`, latest `2026` in `corpus/library-data/`) when promoting an `Unknown<T>`, refining enum/bitflag/timestamp semantics (`src/sections/`, `src/model.rs`), updating `src/analysis/sanity.rs`, or ingesting a new version/snapshot:

```sh
cargo run --release -- sanity-check <path/to/Library.musicdb>
```

### 4. Dependency audit (`cargo deny check`)

Run `cargo deny check` whenever adding, removing, or updating a dependency (advisories need network access for RustSec).

### 5. Release boundary (automatic full sweep)

Run **all four** gates (1–4) once when `git log -1` before your work is a bare `x.y.z` release commit (e.g., `0.14.0`) cut by the user, or when preparing `cargo publish`.

## Library craft

### Safe parsing & numeric hygiene
- Keep `#![forbid(unsafe_code)]`.
- On any input-touching path: **no** `unwrap`, `expect`, `panic!`, `unreachable!`, `todo!`, or raw slice indexing (`buf[a..b]`) on input-derived bounds — use `get(..)`, `split_at_checked`, `binrw`, or checked helpers.
- **Validate before allocating:** check every length/count against remaining stream bytes *before* `vec![0; n]`, `Vec::with_capacity(n)`, or `#[br(count = n)]`.
- Use `checked_add`/`checked_sub` for offsets and `unsigned_abs()`/`checked_*` instead of `-x` on untrusted `i32`/`i64`.
- Explicit casts: `u64::from(x)` to widen, `usize::try_from(x)?`/`u32::try_from(x)?` to narrow; bare `as` only when obviously lossless with a brief comment.
- Reject `header_size` below a struct's minimum (never mask with `saturating_sub`).
- Cap decompression output sizes.

### Wire modeling & parser fidelity
- **Dispatch on out-of-band tags, not global byte sniffing:** switch on header discriminators (`boma.subtype`, `is_nested_rule_group`, `hfma` flags, `major_version`) rather than sniffing payloads (user UTF-16BE can spell `"SLst"`, and misclassified structs vanish from `VisitUnknowns`).
  - *Narrow exception:* prefix inspection is allowed only **scoped inside** a genuinely polymorphic subtype where Apple delegates to a format-detecting API (e.g., `CFPropertyList` XML vs. `bplist00` in plist subtypes; macOS `book` vs. Windows path in path subtypes).
- **Separate within-revision invariants from cross-version migrations:** within a revision, assume global users (non-English, all timezones, macOS/Windows, fresh/signed-out libraries). Across revisions, model `major_version` gates and append-only `header_size` growth consistently instead of ad-hoc `if`s or freezing the latest header size as minimum.
- **Keep Layer 1 wire-faithful; isolate workarounds in Layer 2:** Layer 1 (`src/crypto.rs`, `src/sections/`) adds only Star 1 bounds and Star 2 `Unknown` preservation beyond Apple's parser. Put Apple-quirk recovery heuristics (e.g., pre-1904 `u32` timestamp wraparound) in Layer 2 (`src/model.rs`) with an explicit workaround comment.
- **Treat tangled multi-clause `if`s as a smell:** if decoding a field requires a convoluted boolean expression no C++ engineer would write, the underlying fields aren't cleanly separated yet — keep uncertain bytes in `Unknown<T>` with a hypothesis comment.
- **Never dismiss outliers as "corruption" or "noise":** healthy `.musicdb` files come from Apple's deterministic C++ serializer; outliers are usually the clearest clue (`2040` timestamps = `0 - 3600` DST; `hi32 << 32` = second ID namespace). Only conclude uninitialized padding or an Apple quirk with positive, reproducible evidence; otherwise leave it open.

### Clear, actionable errors
- Return `musicdb::Error` / `MusicDbError` from library code (`anyhow` is CLI-only).
- Lowercase error messages, no trailing period (`"failed to read {path}"`), with helpful context (path, section, offset).
- Omit `#[source]`/`#[from]` fields from the message template (no `{0}` duplication).
- Keep the error enum `#[non_exhaustive]` and trim unconstructed variants.
- **Never swallow errors silently** (no `.ok()`, `let _ =`, `.flatten()` on `read_dir`, or `unwrap_or_default()` on I/O): propagate, record a caller-visible warning (e.g., best-effort sidecar plists), or comment why ignoring is intentional.

### Public API design
- **Future-proof types:** mark public structs/enums `#[non_exhaustive]` except single-field newtypes (`PersistentId`, `ParsePersistentIdError`, `Unknown<T>`, `AppleTimestamp`). Domain records (`Track`, `Album`, `Artist`, `Playlist`, `LibraryMetadata`) may expose `pub` data fields; keep container internals private behind methods, and expose derived values (`stars()`, `flags()`, `raw()`) as methods.
- **Format types & unknowns in `src/sections/`:**
  - Wrap every undecoded field in `Unknown<T>` (never bare ints/arrays/`Vec<u8>`) and register via `visit_unknowns!`. Use `Unknown<TailBytes>` for hot per-item header tails and `Unknown<Vec<u8>>` for rare per-section tails.
  - Split partially-decoded byte arrays cleanly into named fields + `Unknown<T>`.
  - Promote verified fields out of `Unknown<T>` instead of dereferencing `*h.unk_*` in `model.rs` or `sqlite.rs`.
  - Use `AppleTimestamp` for 32-bit Apple timestamps and `SectionKind` for `hsma` dispatch. Call `.and_then(AppleTimestamp::to_utc)` before `.or()` fallbacks so `Some(AppleTimestamp(0))` never shadows the fallback.
  - Keep `VisitUnknowns`/`UnknownVisitor`/`UnknownSection`/`UnknownContext` in `src/sections/`, and keep CLI-only selector syntax, aliases, and `analysis` reports in the CLI — drive CLI unknown scanners from `RawLibraryFile::visit_unknowns` and parity-test CLI tables against `UnknownSection::ALL` rather than maintaining parallel walkers or leaking CLI helpers into `src/sections/`.
- **Clean public surface:** keep internal helpers, serde `with` modules, research utilities, and test helpers `pub(crate)`.
- **Minimal dependency bleed:** ask before putting third-party types (`plist::Value`) in public domain signatures or adding new public dependency error wrappers (existing `0.x` `binrw`/`plist`/`rusqlite` variants in `MusicDbError` are fine).
- **Strong, idiomatic Rust types:**
  - Use `PersistentId(u64)` (16-digit uppercase hex `Display`/`FromStr`), not paired `String` + `u64`.
  - Name types by meaning with the 4-byte magic in the doc comment (`` /// Album record (`iama`). ``), keeping names distinct beyond casing (macOS/Windows/rustdoc).
  - Prefer `From`/`TryFrom`/`FromStr`/`Display` over ad-hoc `parse`/`from_raw`/`to_string` (reserve `from_raw` for raw pointers).
  - Derive `Debug`, `Clone`, `PartialEq`, `Eq`, `Hash`, `Default` where sensible; implement `Display` for user-facing enums; never persist `{:?}` output.
  - Return iterators (`impl Iterator<Item = &Track> + '_`), use named structs over public tuples, and accept `impl AsRef<Path>`.
  - Store one canonical typed enum (`Unknown(raw)` + `.raw()`) instead of paired raw+decoded fields.
  - Build an index once for repeated ID lookups instead of scanning linearly in loops.
- **Layer 1 → 2 → 3 & three-tier bar:** Layer 1 (`src/sections/`) = lossless wire AST; Layer 2 (`src/model.rs`) = domain model; Layer 3 (`src/export.rs` + `src/sqlite.rs`) = 1:1 relational SQLite/JSON export. Triage new fields into Tier 1 (Layer 2 + export), Tier 2 (`extra_strings`), or Tier 3 (Layer 1 only until settled).

### Documentation & our reverse-engineering journal
- Doc comments on every `pub` item (`# Errors` on fallible fns, `# Panics` if panicking), using intra-doc links (`` [`Track`] ``).
- Document raw-format fields with byte offsets (`/// Offset 24..28: …`), marking hypotheses clearly until proven.
- **Capture every discovery permanently** (confirmations, refinements, negative results, narrowed unknowns, mutation ideas): update `src/sections/` docs, record/correct evidence in workspace `history.md`, and add proposed mutations to `next-steps.md` right away — even with no code changes or declined proposals.
- Keep `README.md` doctests compiling and in sync with API changes.
- Pair new user-facing features with a doctest or a file in `examples/`.

### Dependencies, features & licensing
- Stay a **single crate (`musicdb`)** so `cargo add musicdb` and `cargo install musicdb` match.
- Prefer stdlib; new deps need a clear reason and must pass `cargo deny check`.
- Keep CLI/research deps (`clap`, `anyhow`, `tar`, `directories`, `serde_json`, …) optional behind plain features (`serde`, `json`, `sqlite`, `cli`).
- Keep standalone **`Apache-2.0`** + [`NOTICE`](NOTICE) (mandatory Section 4(d) attribution — never `MIT OR Apache-2.0`).
- Respect the MSRV declared by `rust-version` in `Cargo.toml`.

### Code shape & safe file writes
- Keep procedural functions under ~80 lines; flat 1-to-1 lookup tables and full-row SQL bindings may use local `#[expect(clippy::too_many_lines, reason = "...")]`.
- Prefer `#[derive(Default)]` + `..Default::default()` over hand-initializing large structs.
- Always list explicit column names in SQL `INSERT` statements.
- Keep format registries flat, declarative, and single-sourced (`define_boma_subtypes!`, `define_unknown_sections!`, smart-playlist tables — no macro control flow) or parity-tested; dispatch on typed owner/subtype enums, not raw hex literals or `_ => {}`.
- Where `#[non_exhaustive]` forces a `_ =>` arm in CLI/binary code, never lump a real variant into `_ =>`; fail loudly (`unreachable!`/`debug_assert!`) or guard with a parity test over `::ALL`.
- Atomic file writes: write to sibling `.{name}.{pid}.{seq}.tmp`, finish encoders explicitly (`GzEncoder::finish()`), then `rename`.
- **Unified export & SQLite schema parity:** keep `src/export.rs` rows flat (no `#[serde(flatten)]`, exhaustive Layer 2 destructuring) with paired wire enums (`<name>_raw` + `<name>`). `scripts/sqlite-schema.sql` is the canonical DDL executed by `src/sqlite.rs` and parity-checked by `tests/sqlite_schema.rs`; bump `EXPORT_SCHEMA_VERSION` and `PRAGMA user_version` together on breaking changes.

## CLI & reverse-engineering tools (`src/main.rs` and CLI-only modules)

- Keep `main` lean (parse + dispatch to one focused `run_*` fn per subcommand).
- Enforce mutually exclusive flags in `clap` (`conflicts_with`/`conflicts_with_all`) and lower multi-mode flags into typed command/filter enums.
- Format human output via `Display` on report types (not `println!` chains).
- `anyhow` + `.context("…")` is preferred in CLI code; `expect` (with `#[expect(clippy::expect_used, reason = "...")]`) is fine only for non-input invariants, never on parsed library data.
- Keep RE/analysis/donation tools CLI-only rather than in the library's public API.
- Put one-off RE probes in `src/analysis/adhoc/` behind `--features adhoc` (**one file per probe**, shared helpers in `helpers.rs`, wired under `musicdb adhoc <probe>`).
- **CRITICAL — NEVER PARSE `.musicdb` LIBRARY FILES WITH PYTHON (STRICTLY FORBIDDEN):** **ALWAYS** use the Rust `musicdb` CLI or `--features adhoc` Rust probes (`RawLibraryFile` / `Library`). Writing a Python `.musicdb` parser is **FORBIDDEN** — a prior format-`23.1` `hsma` loop bug in Python caused an unbounded OOM that froze the user's machine and forced a hard reboot.
- **Prefer `musicdb` + `--features adhoc` over piping `dump-raw` JSON into Python:** piping hundreds of MB of JSON into Python is slow and invites runtime key typos; incremental `adhoc` probes compile in seconds, use typed APIs, and scan in ms. Use Python only for standalone non-`.musicdb` files or when Python libraries (dataframes, stats, file formats) avoid bloating `Cargo.toml` — pairing a `musicdb` export/`adhoc` probe for heavy lifting with Python where it shines is fine.

## Testing & fixtures

- **Synthetic Rush fixtures:** never commit real libraries or derivatives (PII); build synthetic fixtures in code using **Rush** metadata.
- **Private corpus ergonomics:** `MUSICDB_CORPUS_DIR`-gated tests must return early when unset so contributors and CI stay green.
- **Verified corpus provenance only:** restrict real-corpus tests and RE strictly to `corpus/library-data/` and `corpus/snapshots/`. Never touch `corpus/libraries-music-samples/` (unproven provenance/corruptions).
- **Red-green regression tests:** pair every bug fix with a minimal failing test, watch it fail on old code, then land the fix.
- Use `tempfile::tempdir()` for filesystem tests (no fixed `/tmp` paths).
- Place unit tests in `#[cfg(test)] mod tests` and public API / CLI tests in `tests/`.
- Use `proptest` for round-trip invariants (`parse(serialize(x)) == x`).

## Privacy

- Only log, print, or include personal data in errors when explicitly asked.
- Keep real user library contents out of code, tests, docs, commit messages, and issues.
- Before writing any file that exports or packages library data, tell the user clearly what will be written.

## Versioning & commits

- At **0.x**, minor releases (`0.x`) may break API while patch releases (`0.a.x`) stay semver-safe; build the cleanest API and highlight breaking changes in summaries.
- Cutting releases and bumping `version` in `Cargo.toml` is strictly the user's call — never bump `version` unless asked.
- Use **Conventional Commits** (`feat:`, `fix:`, `perf:`, `refactor:`, `docs:`, `test:`, `chore:`, plus `!` for breaking changes) with imperative subjects under ~72 chars.

## Tooling policy: `clippy.toml` and `deny.toml`

- `Cargo.toml` (`[lints]`, `rust-version`) owns lint levels and MSRV; `clippy.toml` only tunes parameters (**never** set `msrv` in `clippy.toml`).
- Fix warnings in code rather than loosening `clippy.toml` or `[lints]`; silence genuine single-spot misfires with `#[expect(..., reason = "...")]` (never `#[allow]` or crate-wide `#![allow(...)]`).
- In `deny.toml`, prefer upgrading/replacing crates and unifying duplicate versions over `ignore`/`skip`/`skip-tree`; new advisory `ignore`s (with ID + reason) or license allow-list expansions require user approval.

## Hard lines

- **NEVER parse `.musicdb` library files with Python** — always use the Rust `musicdb` CLI or `--features adhoc` probes (`RawLibraryFile` / `Library`).
- Never make parsing lossy to "simplify" a structure.
- Never use global byte-sniffing or corpus-fitted heuristics when an explicit wire discriminator (subtype, flag, version, or header size) governs the parse.
- Never make something `pub` when only tests or the CLI need it.
- Never catch-all-and-ignore errors to make a feature "work".
- Never commit corpus files or break the corpus-test skip behavior when `MUSICDB_CORPUS_DIR` is unset.
- Never run tests against `corpus/libraries-music-samples/` or chase/report issues that only appear there.
- Never loosen lint, `clippy.toml`, or `deny.toml` rules just to get a green build.
- Never commit code changes without running Gate 1 first, and never run `git push` (pushing is strictly the user's call).
- Never report something as verified unless you actually ran the command and saw it pass.
