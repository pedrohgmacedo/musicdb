# musicdb

[![Crates.io](https://img.shields.io/crates/v/musicdb.svg)](https://crates.io/crates/musicdb)
[![docs.rs](https://docs.rs/musicdb/badge.svg)](https://docs.rs/musicdb/latest/musicdb/)
[![CI](https://img.shields.io/github/actions/workflow/status/pedrohgmacedo/musicdb/ci.yml?branch=master&label=CI)](https://github.com/pedrohgmacedo/musicdb/actions/workflows/ci.yml)

**musicdb** is a Rust library and command-line tool for reading, inspecting and exporting `Apple Music Library.musiclibrary` bundles to SQLite and JSON on macOS, Windows and Linux.

Apple doesn't document the `.musicdb` format, and modern Apple Music no longer keeps an `iTunes Music Library.xml` file updated on disk. This crate decrypts and decompresses `Library.musicdb`, parses the binary sections, and builds a typed library model you can query from Rust or export to SQLite and JSON.

> **Status:** The binary format is reverse-engineered and still changing as new Apple Music versions ship, so this crate stays on `0.x` on purpose. It has been tested against libraries from Apple Music and Apple TV 1.4 through 1.7 (format `20.2` through `24.1`, `.musiclibrary` / `.tvlibrary`) on macOS and Windows.

## Installation

### Prebuilt binaries

Download the latest prebuilt archive for macOS, Windows, or Linux from [GitHub Releases](https://github.com/pedrohgmacedo/musicdb/releases/latest), extract `musicdb` (or `musicdb.exe`), and run it from your terminal.

> **macOS / Windows note:** Release binaries are currently unsigned. On macOS, if Gatekeeper blocks the binary on first run, clear the quarantine flag with `xattr -d com.apple.quarantine ./musicdb` (or allow it in *System Settings → Privacy & Security*). On Windows, click *More info → Run anyway* if SmartScreen prompts.

### From source (Cargo)

To install the `musicdb` command-line tool:

```sh
cargo install musicdb
```

To use `musicdb` as a library in a Rust project without pulling in CLI dependencies or bundled SQLite:

```sh
cargo add musicdb --no-default-features
```

### Cargo features

Default features are `["serde", "json", "sqlite", "cli"]` so `cargo install musicdb` works out of the box.

- ***(none)***: Core decryption, raw section parser (`musicdb::sections`), and domain model (`Library`, `Track`, `Album`, `Artist`, `Playlist`, `SocialProfile`).
- **`serde`**: `Serialize` / `Deserialize` implementations across the domain model and raw AST.
- **`json`**: Unified relational export model (`LibraryExport`, `Library::to_export`, `Library::export_json`, `Library::to_export_json_pretty`, `Library::to_export_json_compact`) and lossless Layer-1 AST JSON helpers (`RawLibraryFile::to_json_pretty`, `RawLibraryFile::from_json_str`) without pulling in SQLite (implies `serde`).
- **`sqlite`**: `Library::export_sqlite` via bundled `rusqlite` and `serde_rusqlite`, sharing the exact same schema as JSON export (implies `json`).
- **`cli`**: Builds the `musicdb` binary (implies `json` and `sqlite`).

## Library usage

`Library::open` accepts a path to `Library.musicdb`, a `.musiclibrary` bundle directory, or a parent directory containing one (use `Library::open_default()` to look in your OS Music folder, or `Library::from_bytes(&bytes)` to parse an encrypted `.musicdb` directly from memory):

```rust,no_run
use musicdb::Library;

fn main() -> musicdb::Result<()> {
    let lib = Library::open("path/to/Apple Music Library.musiclibrary")?;

    println!(
        "{} tracks, {} albums, {} artists, {} playlists (app {})",
        lib.tracks.len(),
        lib.albums.len(),
        lib.artists.len(),
        lib.playlists.len(),
        lib.metadata.app_version,
    );

    if let Some(pl) = lib.playlist_by_name("Rush: Studio") {
        for track in lib.playlist_tracks(pl) {
            println!(
                "{} - {} ({} stars)",
                track.artist.as_deref().unwrap_or("?"),
                track.title.as_deref().unwrap_or("?"),
                track.stars(),
            );
        }
    }

    #[cfg(feature = "json")]
    lib.export_json("music.json")?;

    #[cfg(feature = "sqlite")]
    lib.export_sqlite("music.sqlite")?;

    // Always available (no optional feature required)
    lib.export_itunes_xml("iTunes Music Library.xml")?;

    Ok(())
}
```

When opened from a `.musiclibrary` bundle, `Library::open` also reads `Preferences.plist` and `preferences/*.plist` (`Songs.plist`, `Playlist_<ID>.plist`) for view and sorting settings. Any non-fatal `.plist` read issues are recorded in `Library::sidecar_warnings()`.

If you need direct access to the binary layout, `musicdb::sections::RawLibraryFile` exposes the raw `hfma` / `hsma` / `boma` AST (keeping undecoded bytes intact so parsed files round-trip back to identical bytes) and `RawLibraryFile::open_filtered` lets you skip sections you don't need (see `examples/filtered_sections.rs`).

## CLI usage

Most inspection commands accept an optional path and fall back to your default Apple Music library when omitted.

### Exporting to SQLite, JSON, or iTunes XML

```sh
# Export to a normalized SQLite database
musicdb export-sqlite "path/to/Apple Music Library.musiclibrary" music.sqlite

# Export the same normalized relational tables as JSON (writes to stdout if -o is omitted; pass --compact for minified JSON)
musicdb export-json "path/to/Apple Music Library.musiclibrary" -o music.json

# Export an iTunes-compatible `iTunes Music Library.xml` (writes to stdout if -o is omitted; supports --media-root / --rebase-root / --local-only / --no-smart-data)
musicdb export-xml "path/to/Apple Music Library.musiclibrary" -o "iTunes Music Library.xml"
```

### Inspecting a library

```sh
# Header summary, hsma section layout, and round-trip check
musicdb info "path/to/Apple Music Library.musiclibrary"

# Search tracks by 16-char hex Persistent ID or title/artist/album substring
musicdb query-track "path/to/Apple Music Library.musiclibrary" "Tom Sawyer"
musicdb query-track "path/to/Apple Music Library.musiclibrary" 47A081DF30DA6FB2 --json

# List all playlists, or inspect one playlist (including smart playlist rules)
musicdb query-playlist "path/to/Apple Music Library.musiclibrary"
musicdb query-playlist "path/to/Apple Music Library.musiclibrary" "Rush: Studio"

# Dump a binary or XML sidecar plist
musicdb plist "path/to/Apple Music Library.musiclibrary/preferences/Songs.plist"
```

### Format research & reverse engineering

```sh
# Summarize undecoded header fields and boma subtype counts
musicdb unknowns "path/to/Apple Music Library.musiclibrary"

# Query specific unknown fields by struct/section selector, entity, or value
musicdb query-unknowns "path/to/Apple Music Library.musiclibrary" --list-fields
musicdb query-unknowns "path/to/Apple Music Library.musiclibrary" -f iama.unk_27 --nonzero
musicdb query-unknowns "path/to/Apple Music Library.musiclibrary" -f "iama.*" --only-zeros

# Audit raw sections for enum fallthroughs, bitflag contradictions, timestamps, URLs, and referential integrity
musicdb sanity-check "path/to/Apple Music Library.musiclibrary"
musicdb sanity-check "path/to/Apple Music Library.musiclibrary" --category timestamp --category url --include-info --json

# Diff two .musicdb snapshots by Persistent ID and 4-byte offsets
musicdb diff before/Library.musicdb after/Library.musicdb

# Cross-check parsed fields against an exported iTunes Music Library.xml
musicdb xml-check path/to/Library.musicdb "path/to/iTunes Music Library.xml"

# Decrypt and decompress Library.musicdb to raw bytes (refuses to overwrite existing output)
musicdb decrypt -i path/to/Library.musicdb -o raw_library.bin

# [EXPERIMENTAL] Re-compress and encrypt raw bytes back into .musicdb format (validates by default)
musicdb encrypt -i raw_library.bin -o Library.rebuilt.musicdb

# Dump the lossless Layer-1 binary AST (RawLibraryFile) as JSON for format research (unstable schema)
musicdb dump-raw "path/to/Apple Music Library.musiclibrary" -o raw_ast.json

# List or print/extract embedded scripts/ files (`sqlite-schema.sql`, `enrich-raw.jq`, `enrich-raw.py`, `modify-persistent-id.py`; alias: `docs`)
musicdb scripts
musicdb scripts sqlite-schema.sql
musicdb scripts enrich-raw.py -o enrich-raw.py

# Annotate raw AST JSON with known boma subtypes, section kinds, enums, and bitflags (non-destructive)
# Using jq:
musicdb dump-raw "path/to/Apple Music Library.musiclibrary" \
  | jq --argjson sym "$(musicdb dump-raw --symbols)" "$(musicdb scripts enrich-raw.jq)"

# Same non-destructive enrichment using Python via uv:
musicdb dump-raw "path/to/Apple Music Library.musiclibrary" \
  | uv run scripts/enrich-raw.py --symbols <(musicdb dump-raw --symbols) --stdin --stdout

# [EXPERIMENTAL] Rebuild raw binary (or encrypted .musicdb with --encrypt) from unmodified dump-raw JSON
# Example: rewrite the Library Persistent ID across all mirrors (work on a backup; update Library Preferences.musicdb too)
musicdb dump-raw path/to/Library.musicdb \
  | uv run scripts/modify-persistent-id.py --id 0123456789ABCDEF --stdin --stdout \
  | musicdb ingest-raw --stdin --encrypt -o Library.modified.musicdb

# Package .musiclibrary metadata (without audio or artwork files) for format research
musicdb donate-library
```

## Export schema (SQLite & JSON)

`Library::export_sqlite` (`musicdb export-sqlite`) and `Library::export_json` (`musicdb export-json`) share the same relational schema (`EXPORT_SCHEMA_VERSION = 5`, written to SQLite `PRAGMA user_version` and JSON `schema_version`), built from one set of row structs in `musicdb::export`. In JSON, `library_metadata` is a single object and every other table is an array of row objects; SQLite also adds indexes and convenience views (see `scripts/sqlite-schema.sql` for the canonical DDL):

| Table / View | Contents |
| :--- | :--- |
| `library_metadata` | Single row/object with library IDs, app/format version, timezone offset, media folder paths, global preferences, and Songs view sort/mode settings. |
| `songs_visible_columns` | Ordered visible column names for the global Songs view (from `Songs.plist`). |
| `tracks` | Track tags, sort strings and modes, audio/codec properties, gapless metadata, ratings, play/skip counts, UTC timestamps, file URLs, and iCloud/Store IDs. |
| `track_extra_strings` | Normalized extra track string tags (`(track_persistent_id, key, value)`). |
| `albums` | Album records (`iama`), including ratings, favorites, Apple Music catalog genre, motion artwork URLs, editorial notes, and Store/cloud IDs. |
| `artists` | Artist records (`iAma`), sort names, favorites, Store/cloud IDs, and artwork references. |
| `playlists` | Folders, user playlists, smart playlists, subscribed catalog playlists, and system playlists, plus smart-playlist options and view preferences. |
| `playlist_items` | Ordered `(playlist_persistent_id, position, track_persistent_id)` rows. |
| `playlist_visible_columns` | Ordered visible column names per playlist (from `Playlist_<ID>.plist`). |
| `smart_playlist_rule_groups` | Normalized `SLst` rule group tree nodes (`group_id`, `parent_group_id`, `position`, `depth`, `conjunction`, `negated`), including group-only and empty groups. |
| `smart_playlist_rules` | `SLst` leaf rule conditions linked via `(playlist_persistent_id, group_id)` with sibling `position`, `field_raw`/`field`, `operator_raw`/`operator`, human-readable `description`, and `value_json`. |
| `social_profiles` | Apple Music social profiles (`isma`) referenced by shared playlists. |
| `pending_cloud_deletions` | Pending offline iCloud Music Library track deletions (`dCma`). |
| `v_playlist_tracks` | SQLite view joining `playlists`, `playlist_items`, and `tracks` in playlist order (excluding the internal master playlist, folder unions, and hidden cloud-only container). |
| `v_tracks_enriched` | SQLite view joining `tracks` with linked `albums` and `artists` fields. |

## Acknowledgments

Early reverse-engineering of the `.musicdb` container and core record layouts built on prior community documentation:

- [Gary Vollink's Apple Musicdb Format](https://home.vollink.com/gary/playlister/musicdb.html) (part of [Playlister](https://home.vollink.com/gary/playlister))
- [Apple-Music-Editor](https://github.com/achen1296/Apple-Music-Editor)

## License

Licensed under the Apache License, Version 2.0 (see `LICENSE` and `NOTICE`).
