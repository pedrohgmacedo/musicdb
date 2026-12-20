//! CLI inspector, exporter, and reverse-engineering toolkit for Apple Music `.musicdb` libraries.

mod analysis;
mod donate;

use std::fs::{self, OpenOptions};
use std::io::{self, BufReader, IsTerminal, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::{CommandFactory, Parser, Subcommand};
use clap_complete::{Shell, generate};
use serde::Deserialize;

use crate::analysis::{
    FieldListFilter, LibraryDiffReport, Limit, OutputLayout, QueryCommand, SanityCategory,
    SanityCheckOptions, UnknownsReport, ValuePredicate, XmlComparisonReport, analyze_sanity,
    analyze_unknowns, compare_with_itunes_xml, diff_libraries, query_unknowns,
};
use crate::donate::{
    DEFAULT_DONATED_LIBRARY_ARCHIVE, DEFAULT_DONATED_PREVIOUS_LIBRARIES_ARCHIVE,
    discover_default_previous_libraries_path, find_musiclibrary_bundle,
    find_previous_libraries_dir, find_previous_libraries_for_bundle, list_previous_library_bundles,
    package_donated_library, package_donated_previous_libraries,
};
use musicdb::sections::{HsmaChild, HsmaSection};
use musicdb::{
    DEFAULT_MUSICDB_KEY, Library, Playlist, RawLibraryFile, compress_and_encrypt_bytes,
    discover_default_library_path, load_raw_musicdb,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Subcommand)]
enum EmbeddedScript {
    /// jq script that annotates `dump-raw` JSON using `--symbols`
    #[command(name = "enrich-raw.jq")]
    EnrichRawJq,
    /// Python 3 (`uv`) script that annotates `dump-raw` JSON using `--symbols`
    #[command(name = "enrich-raw.py")]
    EnrichRawPy,
    /// [EXPERIMENTAL] Python 3 (`uv`) script that rewrites the Library Persistent ID in `dump-raw` JSON
    #[command(name = "modify-persistent-id.py")]
    ModifyPersistentIdPy,
    /// Canonical SQLite DDL executed by `export-sqlite`
    #[command(name = "sqlite-schema.sql")]
    SqliteSchemaSql,
}

impl EmbeddedScript {
    const ALL: &[Self] = &[
        Self::EnrichRawJq,
        Self::EnrichRawPy,
        Self::ModifyPersistentIdPy,
        Self::SqliteSchemaSql,
    ];

    const fn name(self) -> &'static str {
        match self {
            Self::EnrichRawJq => "enrich-raw.jq",
            Self::EnrichRawPy => "enrich-raw.py",
            Self::ModifyPersistentIdPy => "modify-persistent-id.py",
            Self::SqliteSchemaSql => "sqlite-schema.sql",
        }
    }

    const fn description(self) -> &'static str {
        match self {
            Self::EnrichRawJq => "jq script that annotates `dump-raw` JSON using `--symbols`",
            Self::EnrichRawPy => {
                "Python 3 (`uv`) script that annotates `dump-raw` JSON using `--symbols`"
            }
            Self::ModifyPersistentIdPy => {
                "[EXPERIMENTAL] Python 3 (`uv`) script that rewrites the Library Persistent ID in `dump-raw` JSON"
            }
            Self::SqliteSchemaSql => "Canonical SQLite DDL executed by `export-sqlite`",
        }
    }

    const fn contents(self) -> &'static str {
        match self {
            Self::EnrichRawJq => include_str!("../scripts/enrich-raw.jq"),
            Self::EnrichRawPy => include_str!("../scripts/enrich-raw.py"),
            Self::ModifyPersistentIdPy => include_str!("../scripts/modify-persistent-id.py"),
            Self::SqliteSchemaSql => include_str!("../scripts/sqlite-schema.sql"),
        }
    }
}

fn write_stdout_or_exit(args: std::fmt::Arguments<'_>) {
    if let Err(err) = io::stdout().write_fmt(args) {
        if err.kind() == io::ErrorKind::BrokenPipe {
            std::process::exit(0);
        }
        // Best-effort diagnostic to stderr before exiting on non-BrokenPipe stdout error.
        let _ = writeln!(io::stderr(), "error: failed printing to stdout: {err}");
        std::process::exit(1);
    }
}

macro_rules! print {
    ($($arg:tt)*) => {{
        $crate::write_stdout_or_exit(format_args!($($arg)*));
    }};
}

macro_rules! println {
    () => {{
        $crate::write_stdout_or_exit(format_args!("\n"));
    }};
    ($($arg:tt)*) => {{
        $crate::write_stdout_or_exit(format_args!("{}\n", format_args!($($arg)*)));
    }};
}

#[derive(Parser)]
#[command(
    name = "musicdb",
    version,
    about = "Apple Music .musicdb parser, inspector, and format analysis toolkit"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Display library header metadata, hsma section layout, and verify 100% lossless byte round-trip
    Info {
        /// Path to Library.musicdb or .musiclibrary directory (defaults to user Music library if omitted)
        path: Option<PathBuf>,
    },

    /// Scan all unknown byte regions, list boma subtypes, and verify structural hypotheses
    Unknowns {
        /// Path to Library.musicdb or .musiclibrary directory (defaults to user Music library if omitted)
        path: Option<PathBuf>,
        /// Emit full report as JSON
        #[arg(long)]
        json: bool,
    },

    /// Audit raw section fields for enum fallthroughs, unknown bitflags, invalid timestamps, numeric bounds, and corrupt payloads
    SanityCheck {
        /// Path to Library.musicdb or .musiclibrary directory (defaults to user Music library if omitted)
        path: Option<PathBuf>,
        /// Include informational observations (e.g. expected future lease/release dates, known sentinel 2)
        #[arg(long)]
        include_info: bool,
        /// Restrict findings to one or more categories (repeatable: timestamp, enum, bitflag, string, bounds, url)
        #[arg(short, long, value_enum)]
        category: Vec<SanityCategory>,
        /// Override current UTC timestamp for future-date checks (RFC 3339, e.g. `2026-11-25T00:00:00Z`)
        #[arg(long)]
        now: Option<String>,
        /// Maximum examples per distinct value bucket (default: 5)
        #[arg(long, conflicts_with = "all")]
        examples: Option<usize>,
        /// Show all matching examples per value bucket (no truncation)
        #[arg(long, conflicts_with = "examples")]
        all: bool,
        /// Emit structured JSON report
        #[arg(long)]
        json: bool,
    },

    /// Query raw unknown binary fields and unhandled boma subtypes with entity context
    QueryUnknowns(QueryUnknownsArgs),

    /// Diff two .musicdb snapshots (e.g. 2024 vs 2025 vs 2026) by Persistent ID and raw byte offsets
    Diff {
        /// Older .musicdb path
        path_a: PathBuf,
        /// Newer .musicdb path
        path_b: PathBuf,
        /// Emit full report as JSON
        #[arg(long)]
        json: bool,
    },

    /// Cross-reference a .musicdb file against an iTunes Music Library.xml file by Persistent ID
    XmlCheck {
        /// Path to Library.musicdb
        musicdb_path: PathBuf,
        /// Path to iTunes Music Library.xml
        xml_path: PathBuf,
        /// Emit full report as JSON
        #[arg(long)]
        json: bool,
    },

    /// Decrypt and decompress a .musicdb file into raw binary bytes
    Decrypt {
        /// Input .musicdb file or .musiclibrary directory
        #[arg(short, long)]
        input: PathBuf,
        /// Output raw binary file (refuses to overwrite existing files)
        #[arg(short, long)]
        output: PathBuf,
    },

    /// [EXPERIMENTAL] Compress and encrypt raw decrypted .musicdb bytes back into .musicdb format
    Encrypt {
        /// Input raw decrypted binary file
        #[arg(short, long)]
        input: PathBuf,
        /// Output encrypted .musicdb file (refuses to overwrite existing files)
        #[arg(short, long)]
        output: PathBuf,
        /// Skip `RawLibraryFile` parse and framing validation before encrypting
        #[arg(long)]
        no_validate: bool,
    },

    /// Export the Apple Music Library as normalized relational JSON matching the SQLite schema.
    /// Note: The exported JSON includes personal metadata from Library.musicdb (such as account IDs and purchaser emails).
    ExportJson {
        /// Path to Library.musicdb or .musiclibrary directory
        input: PathBuf,
        /// Optional output JSON file path (prints to stdout if omitted; refuses to overwrite existing files)
        #[arg(short, long)]
        output: Option<PathBuf>,
        /// Emit compact single-line JSON instead of pretty-printed JSON
        #[arg(long)]
        compact: bool,
    },

    /// Export the entire Apple Music Library into a normalized, indexed SQLite database (.sqlite / .db).
    /// Note: The exported database includes personal metadata from Library.musicdb (such as account IDs and purchaser emails).
    ExportSqlite {
        /// Path to Library.musicdb or .musiclibrary directory
        input: PathBuf,
        /// Output SQLite file path (refuses to overwrite existing files)
        output: PathBuf,
    },

    /// Dump the low-level Layer-1 lossless binary AST (`RawLibraryFile`) as JSON for format research.
    /// Note: The Layer-1 JSON schema is unstable and mirrors internal wire structures; includes personal metadata from Library.musicdb.
    DumpRaw {
        /// Path to Library.musicdb or .musiclibrary directory
        #[arg(required_unless_present = "symbols")]
        input: Option<PathBuf>,
        /// Optional output file path (refuses to overwrite existing files; when omitted, streams to pipes or requires `--stdout` on a terminal)
        #[arg(short, long, conflicts_with = "stdout")]
        output: Option<PathBuf>,
        /// Allow writing large raw AST JSON directly to an interactive terminal
        #[arg(long, conflicts_with = "output")]
        stdout: bool,
        /// Emit compact single-line JSON instead of pretty-printed JSON
        #[arg(long)]
        compact: bool,
        /// Emit machine-readable JSON catalog of known wire subtypes, section kinds, enums, and bitflags
        #[arg(long, conflicts_with = "input")]
        symbols: bool,
    },

    /// [EXPERIMENTAL] Rebuild raw binary bytes (or an encrypted .musicdb with --encrypt) from unmodified `dump-raw` JSON
    IngestRaw(IngestRawArgs),

    /// List or extract embedded helper scripts and SQL schema files from `scripts/`
    #[command(visible_alias = "docs", disable_help_subcommand = true)]
    Scripts {
        /// Embedded filename to print to stdout or extract with `-o` (omit to list available files)
        #[command(subcommand)]
        filename: Option<EmbeddedScript>,
        /// Write the embedded file to disk instead of stdout (refuses to overwrite existing files)
        #[arg(short, long, global = true)]
        output: Option<PathBuf>,
    },

    /// Query a specific playlist by name or Persistent ID, or list all playlists when query is omitted
    QueryPlaylist {
        /// Path to Library.musicdb or .musiclibrary directory
        input: PathBuf,
        /// Playlist name or 16-char hex Persistent ID (omit to list all playlists)
        query: Option<String>,
        /// Emit as JSON
        #[arg(long)]
        json: bool,
    },

    /// Query tracks by Persistent ID or case-insensitive title/artist/album substring
    QueryTrack {
        /// Path to Library.musicdb or .musiclibrary directory
        input: PathBuf,
        /// 16-char hex Persistent ID or search string
        query: String,
        /// Emit as JSON
        #[arg(long)]
        json: bool,
    },

    /// Inspect a binary or XML .plist file (e.g. Preferences.plist or preferences/Playlist_*.plist)
    Plist {
        /// Path to .plist file
        path: PathBuf,
    },

    /// Package Apple Music Library metadata files (excluding media and artwork images) into a .tar.gz archive for format research.
    /// Note: Library.musicdb contains personal metadata such as purchaser names, Apple ID emails, and account IDs.
    DonateLibrary {
        /// Optional path to Apple Music folder or .musiclibrary bundle (auto-discovers default library if omitted)
        path: Option<PathBuf>,
        /// Output archive path (defaults to donated-music-library.tar.gz; use .tar for uncompressed archive)
        #[arg(short, long, default_value = DEFAULT_DONATED_LIBRARY_ARCHIVE)]
        output: PathBuf,
        /// Skip interactive confirmation prompts
        #[arg(short, long)]
        yes: bool,
    },

    /// Package all Previous Libraries metadata bundles (excluding media and artwork images) into a .tar.gz archive for format research.
    /// Note: Library.musicdb contains personal metadata such as purchaser names, Apple ID emails, and account IDs.
    DonatePreviousLibraries {
        /// Optional path to Previous Libraries or Apple Music folder (auto-discovers default location if omitted)
        path: Option<PathBuf>,
        /// Output archive path (defaults to donated-previous-libraries.tar.gz; use .tar for uncompressed archive)
        #[arg(short, long, default_value = DEFAULT_DONATED_PREVIOUS_LIBRARIES_ARCHIVE)]
        output: PathBuf,
        /// Skip interactive confirmation prompts
        #[arg(short, long)]
        yes: bool,
    },

    /// Generate shell completions for bash, zsh, fish, elvish, or powershell
    Completions {
        /// Target shell
        shell: Shell,
    },

    /// Run optional ad-hoc reverse-engineering probes (requires `--features adhoc`)
    #[cfg(feature = "adhoc")]
    Adhoc {
        /// Specific ad-hoc probe to run
        #[command(subcommand)]
        command: crate::analysis::adhoc::AdhocCommand,
    },
}

#[derive(clap::Args)]
struct IngestRawArgs {
    /// Input unmodified `dump-raw` JSON file
    #[arg(
        short,
        long,
        required_unless_present = "stdin",
        conflicts_with = "stdin"
    )]
    input: Option<PathBuf>,
    /// Read unmodified `dump-raw` JSON from stdin (for pipes)
    #[arg(long, conflicts_with = "input")]
    stdin: bool,
    /// Output binary file path (raw binary by default, or encrypted .musicdb with --encrypt; refuses to overwrite existing files)
    #[arg(short, long)]
    output: PathBuf,
    /// Compress and encrypt the serialized bytes into .musicdb disk format
    #[arg(long)]
    encrypt: bool,
    /// Skip framing and binary re-parse validation before writing
    #[arg(long)]
    no_validate: bool,
}

enum IngestInput {
    File(PathBuf),
    Stdin,
}

impl IngestRawArgs {
    fn into_parts(self) -> Result<(IngestInput, PathBuf, bool, bool)> {
        let input = if self.stdin {
            IngestInput::Stdin
        } else {
            let path = self
                .input
                .context("missing input source: pass `-i/--input <FILE>` or `--stdin`")?;
            IngestInput::File(path)
        };
        Ok((input, self.output, self.encrypt, self.no_validate))
    }
}

#[derive(clap::Args)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "clap CLI flag definition converted immediately into typed QueryCommand"
)]
struct QueryUnknownsArgs {
    /// Path to Library.musicdb or .musiclibrary directory (defaults to user Music library if omitted)
    path: Option<PathBuf>,

    /// Field or section selector in code notation (e.g. `iama.unk_27`, `AlbumItemHeader.unk_27`, `TrackNumerics.unk_116`, `iama.*`, `boma:0x0042`)
    #[arg(
        short,
        long,
        help_heading = "Selection Filters",
        required_unless_present_any = ["entity", "list_fields"]
    )]
    field: Option<String>,
    /// Filter by entity: `[album|artist|track|playlist|profile|library:]<persistent_id|substring>`
    #[arg(short, long, help_heading = "Selection Filters")]
    entity: Option<String>,
    /// Exclude zeros (query: non-zero occurrences; --list-fields: fields with >= 1 non-zero value)
    #[arg(
        long,
        help_heading = "Selection Filters",
        conflicts_with_all = ["include_zero", "only_zeros", "value"]
    )]
    nonzero: bool,
    /// Only zeros (query: zero / all-zero occurrences; --list-fields: fields where all observed instances are zero)
    #[arg(
        long,
        help_heading = "Selection Filters",
        conflicts_with_all = ["nonzero", "include_zero", "value"]
    )]
    only_zeros: bool,

    /// Filter to instances matching a value (decimal/signed int, 0x... hex, byte-hex, or exact formatted value)
    #[arg(
        short,
        long,
        help_heading = "Query Modifiers",
        conflicts_with_all = ["list_fields", "nonzero", "include_zero", "only_zeros"]
    )]
    value: Option<String>,
    /// Include zero occurrences even in multi-field or entity-only queries
    #[arg(
        long,
        help_heading = "Query Modifiers",
        conflicts_with_all = ["list_fields", "nonzero", "only_zeros", "value"]
    )]
    include_zero: bool,
    /// Print matching occurrences flat without grouping by distinct value
    #[arg(long, help_heading = "Query Modifiers", conflicts_with = "list_fields")]
    flat: bool,
    /// Maximum examples per distinct value bucket (default: 5 grouped, 50 --flat)
    #[arg(
        long,
        help_heading = "Query Modifiers",
        conflicts_with_all = ["all", "list_fields"]
    )]
    examples: Option<usize>,
    /// Maximum sample tracks included in Album / Artist / Playlist entity context (default: 5)
    #[arg(
        long,
        help_heading = "Query Modifiers",
        conflicts_with_all = ["all", "list_fields"]
    )]
    tracks: Option<usize>,
    /// Show all matching entity examples and remove sample-track cap
    #[arg(
        long,
        help_heading = "Query Modifiers",
        conflicts_with_all = ["examples", "tracks", "list_fields"]
    )]
    all: bool,

    /// List unknown field selectors and unhandled boma subtypes present in the file, then exit
    #[arg(
        long,
        help_heading = "Mode & Output",
        conflicts_with_all = ["value", "include_zero", "flat", "examples", "tracks", "all"]
    )]
    list_fields: bool,
    /// Emit structured JSON
    #[arg(long, help_heading = "Mode & Output")]
    json: bool,
}

impl QueryUnknownsArgs {
    fn into_command(self) -> (Option<PathBuf>, QueryCommand, bool) {
        let cmd = if self.list_fields {
            let zero_filter = if self.nonzero {
                FieldListFilter::NonZero
            } else if self.only_zeros {
                FieldListFilter::OnlyZeros
            } else {
                FieldListFilter::All
            };
            QueryCommand::ListFields {
                field: self.field,
                entity: self.entity,
                zero_filter,
            }
        } else {
            let value_filter = if let Some(val) = self.value {
                Some(ValuePredicate::Exact(val))
            } else if self.nonzero {
                Some(ValuePredicate::NonZero)
            } else if self.include_zero {
                Some(ValuePredicate::IncludeZero)
            } else if self.only_zeros {
                Some(ValuePredicate::OnlyZeros)
            } else {
                None
            };
            let layout = if self.flat {
                OutputLayout::Flat
            } else {
                OutputLayout::Grouped
            };
            let examples = if self.all {
                Some(Limit::Unlimited)
            } else {
                self.examples.map(Limit::Capped)
            };
            let tracks = if self.all {
                Limit::Unlimited
            } else {
                Limit::Capped(self.tracks.unwrap_or(5))
            };
            QueryCommand::Query {
                field: self.field,
                entity: self.entity,
                value_filter,
                layout,
                examples,
                tracks,
            }
        };
        (self.path, cmd, self.json)
    }
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    if let Err(err) = dispatch_command(cli.command) {
        if err
            .downcast_ref::<io::Error>()
            .is_some_and(|io_err| io_err.kind() == io::ErrorKind::BrokenPipe)
        {
            return Ok(());
        }
        return Err(err);
    }
    Ok(())
}

fn dispatch_command(command: Commands) -> Result<()> {
    match command {
        Commands::Info { path } => run_info(path),
        Commands::Unknowns { path, json } => run_unknowns(path, json),
        Commands::SanityCheck {
            path,
            include_info,
            category,
            now,
            examples,
            all,
            json,
        } => run_sanity_check(path, include_info, category, now, examples, all, json),
        Commands::QueryUnknowns(args) => {
            let (path, cmd, json) = args.into_command();
            run_query_unknowns(path, &cmd, json)
        }
        Commands::Diff {
            path_a,
            path_b,
            json,
        } => run_diff(&path_a, &path_b, json),
        Commands::XmlCheck {
            musicdb_path,
            xml_path,
            json,
        } => run_xml_check(&musicdb_path, &xml_path, json),
        Commands::Decrypt { input, output } => run_decrypt(&input, &output),
        Commands::Encrypt {
            input,
            output,
            no_validate,
        } => run_encrypt(&input, &output, no_validate),
        Commands::ExportJson {
            input,
            output,
            compact,
        } => run_export_json(&input, output.as_deref(), compact),
        Commands::ExportSqlite { input, output } => run_export_sqlite(&input, &output),
        Commands::DumpRaw {
            input,
            output,
            stdout,
            compact,
            symbols,
        } => {
            if symbols {
                run_dump_raw_symbols(output.as_deref(), compact)
            } else {
                let input = input.context("missing input path for dump-raw")?;
                run_dump_raw(&input, output.as_deref(), stdout, compact)
            }
        }
        Commands::IngestRaw(args) => {
            let (input, output, encrypt, no_validate) = args.into_parts()?;
            run_ingest_raw(&input, &output, encrypt, no_validate)
        }
        Commands::Scripts { filename, output } => run_scripts(filename, output.as_deref()),
        Commands::QueryPlaylist { input, query, json } => {
            run_query_playlist(&input, query.as_deref(), json)
        }
        Commands::QueryTrack { input, query, json } => run_query_track(&input, &query, json),
        Commands::Plist { path } => run_plist(&path),
        Commands::DonateLibrary { path, output, yes } => {
            run_donate_library(path.as_deref(), &output, yes)
        }
        Commands::DonatePreviousLibraries { path, output, yes } => {
            run_donate_previous_libraries(path.as_deref(), &output, yes)
        }
        Commands::Completions { shell } => {
            run_completions(shell);
            Ok(())
        }
        #[cfg(feature = "adhoc")]
        Commands::Adhoc { command } => crate::analysis::adhoc::run(command),
    }
}

fn prompt_yes_no(question: &str) -> Result<bool> {
    print!("{question} [y/N]: ");
    io::stdout().flush()?;
    let mut input = String::new();
    io::stdin().read_line(&mut input)?;
    let trimmed = input.trim().to_ascii_lowercase();
    Ok(trimmed == "y" || trimmed == "yes")
}

fn resolve_path(path: Option<PathBuf>) -> Result<PathBuf> {
    match path {
        Some(p) => Ok(p),
        None => discover_default_library_path().ok_or_else(|| {
            anyhow::anyhow!(
                "No path provided and no default Apple Music Library found in the user's Music directory"
            )
        }),
    }
}

fn ensure_output_not_exists(output_path: &Path) -> Result<()> {
    let exists = output_path
        .try_exists()
        .with_context(|| format!("failed to inspect output path {}", output_path.display()))?
        || fs::symlink_metadata(output_path).is_ok();
    if exists {
        bail!("refusing to overwrite existing path: {}", output_path.display());
    }
    Ok(())
}

fn write_file_atomic_no_clobber(output_path: &Path, bytes: &[u8]) -> Result<()> {
    static TEMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    ensure_output_not_exists(output_path)?;
    let parent = output_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let file_name = output_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("musicdb.out");
    let seq = TEMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let temp_path = parent.join(format!(".{file_name}.{}.{seq}.tmp", std::process::id()));
    let write_res = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp_path)
        .and_then(|mut f| f.write_all(bytes));
    if let Err(err) = write_res {
        let _ = fs::remove_file(&temp_path);
        return Err(err)
            .with_context(|| format!("failed to write temporary file {}", temp_path.display()));
    }
    match fs::hard_link(&temp_path, output_path) {
        Ok(()) => {
            let _ = fs::remove_file(&temp_path);
            Ok(())
        }
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
            let _ = fs::remove_file(&temp_path);
            bail!("refusing to overwrite existing path: {}", output_path.display());
        }
        Err(err) if err.kind() == io::ErrorKind::Unsupported => {
            let _ = fs::remove_file(&temp_path);
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(output_path)
                .with_context(|| {
                    format!("refusing to overwrite or open output path {}", output_path.display())
                })?;
            file.write_all(bytes).with_context(|| {
                format!("failed to write output path {}", output_path.display())
            })?;
            Ok(())
        }
        Err(err) => {
            let _ = fs::remove_file(&temp_path);
            Err(err).with_context(|| {
                format!("failed to place output file at {}", output_path.display())
            })
        }
    }
}

const fn yes_no(opt: Option<u64>) -> &'static str {
    if opt.is_some() { "yes" } else { "no" }
}

fn run_info(path: Option<PathBuf>) -> Result<()> {
    let path = resolve_path(path)?;
    let raw_bytes = load_raw_musicdb(&path)?;
    let raw = RawLibraryFile::from_raw_bytes(&raw_bytes)?;
    let reserialized = raw.to_raw_bytes()?;
    let roundtrip_exact = raw_bytes == reserialized;
    let lib = Library::from(&raw);
    let m = &lib.metadata;

    println!("=== MusicDB File Summary: {} ===", path.display());
    println!("Raw Decompressed Size : {} bytes", raw_bytes.len());
    println!("Encrypted File Size   : {} bytes", m.file_size);
    println!(
        "Lossless Round-Trip   : {} ({} bytes -> {} bytes)",
        if roundtrip_exact {
            "PASS (100% byte-identical)"
        } else {
            "MISMATCH"
        },
        raw_bytes.len(),
        reserialized.len()
    );
    println!(
        "App Version           : {} (format {}.{}, domain={})",
        m.app_version, m.format_major_version, m.format_minor_version, m.library_domain
    );
    println!("HSMA Sections         : {}", m.hsma_count);
    println!("Library Persistent ID : {}", m.persistent_id);
    println!(
        "iTunes Persistent ID  : {}",
        m.itunes_persistent_id
            .map_or_else(|| "<none>".to_string(), |id| id.to_string())
    );
    println!(
        "Date Modified         : {}",
        m.date_modified
            .map_or_else(|| "<none>".to_string(), |d| d.to_string())
    );
    let tz_hours = f64::from(m.timezone_offset_seconds) / 3600.0;
    println!("Timezone Offset (s)   : {} ({tz_hours:+.1}h)", m.timezone_offset_seconds);
    println!(
        "Cloud Library State   : {}",
        m.cloud_library_state
            .map_or_else(|| "<none>".to_string(), |s| s.to_string())
    );
    println!(
        "Accounts Present      : active={}, cloud={}, store={}",
        yes_no(m.active_account_id),
        yes_no(m.cloud_library_account_id),
        yes_no(m.store_account_id),
    );
    println!(
        "Header Counts         : tracks={}, albums={}, artists={}, playlists={}",
        raw.outer_header.track_count,
        raw.outer_header.album_count,
        raw.outer_header.artist_count,
        raw.outer_header.playlist_count
    );
    println!(
        "Parsed Counts         : tracks={}, albums={}, artists={}, playlists={}, social_profiles={}",
        lib.tracks.len(),
        lib.albums.len(),
        lib.artists.len(),
        lib.playlists.len(),
        lib.social_profiles.len()
    );
    if let Some(uri) = &m.media_folder_uri {
        println!("Media Folder URI      : {uri}");
    }
    if let Some(p) = &m.media_folder_path {
        println!("Media Folder Path     : {p}");
    }
    if let Some(itl) = &m.imported_itl_path {
        println!("Imported .itl Path    : {itl}");
    }
    print_hsma_sections(&raw.sections, &raw.trailing_bytes);
    Ok(())
}

fn print_hsma_sections(sections: &[HsmaSection], trailing_bytes: &[u8]) {
    println!("\n=== hsma Major Sections ({}) ===", sections.len());
    for (i, sec) in sections.iter().enumerate() {
        let desc = describe_hsma_child(&sec.child);
        println!(
            "  [{i}] section_kind={:<2} ({}) total_size={:<10} -> {desc}",
            sec.header.section_kind,
            sec.header.kind(),
            sec.header.effective_total_size(),
        );
    }
    if !trailing_bytes.is_empty() {
        println!("Trailing bytes after last hsma: {}", trailing_bytes.len());
    }
}

fn describe_hsma_child(child: &HsmaChild) -> String {
    match child {
        HsmaChild::InnerHfma(h) => format!("InnerHfma (header_size={})", h.header_size),
        HsmaChild::LibraryMaster(p) => format!(
            "plma LibraryMaster (header_size={}, bomas={})",
            p.header.header_size,
            p.bomas.len()
        ),
        HsmaChild::AlbumList(l) => format!(
            "lama AlbumList (header_size={}, albums={})",
            l.header.header_size,
            l.albums.len()
        ),
        HsmaChild::ArtistList(l) => format!(
            "lAma ArtistList (header_size={}, artists={})",
            l.header.header_size,
            l.artists.len()
        ),
        HsmaChild::TrackList(l) => format!(
            "ltma TrackList (header_size={}, tracks={})",
            l.header.header_size,
            l.tracks.len()
        ),
        HsmaChild::PlaylistList(l) => format!(
            "lPma PlaylistList (header_size={}, playlists={})",
            l.header.header_size,
            l.playlists.len()
        ),
        HsmaChild::PendingCloudDeletions(d) => format!(
            "DCma PendingCloudDeletions (header_size={}, items={})",
            d.header.header_size,
            d.items.len()
        ),
        HsmaChild::SocialProfileList(s) => format!(
            "Lsma SocialProfileList (header_size={}, profiles={})",
            s.header.header_size,
            s.profiles.len()
        ),
        HsmaChild::Padding(p) => format!("LPma Padding (section_size={})", p.section_size),
        HsmaChild::Unknown {
            kind,
            signature,
            raw_bytes,
        } => format!(
            "Unknown(kind={kind}, sig={:?}, len={})",
            String::from_utf8_lossy(signature),
            raw_bytes.len()
        ),
        HsmaChild::Skipped { kind, raw_bytes } => {
            format!("Skipped(kind={kind}, len={})", raw_bytes.len())
        }
        other => unreachable!("unhandled HsmaChild variant in describe_hsma_child: {other:?}"),
    }
}

fn run_unknowns(path: Option<PathBuf>, json: bool) -> Result<()> {
    let path = resolve_path(path)?;
    let raw = RawLibraryFile::open(&path)?;
    let report = analyze_unknowns(&raw);
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print_unknowns_report(&path, &report);
    }
    Ok(())
}

fn run_sanity_check(
    path: Option<PathBuf>,
    include_info: bool,
    categories: Vec<SanityCategory>,
    now: Option<String>,
    examples: Option<usize>,
    all: bool,
    json: bool,
) -> Result<()> {
    let mut opts = SanityCheckOptions {
        include_info,
        categories,
        ..SanityCheckOptions::default()
    };
    if let Some(now_str) = now {
        opts.reference_now = now_str.parse::<jiff::Timestamp>().map_err(|err| {
            anyhow::anyhow!("invalid --now RFC 3339 timestamp {now_str:?}: {err}")
        })?;
    }
    if all {
        opts.max_examples = usize::MAX;
    } else if let Some(limit) = examples {
        opts.max_examples = limit;
    }
    let path = resolve_path(path)?;
    let raw = RawLibraryFile::open(&path)?;
    let report = analyze_sanity(&raw, &opts);
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print!("{report}");
    }
    Ok(())
}

fn run_query_unknowns(path: Option<PathBuf>, command: &QueryCommand, json: bool) -> Result<()> {
    let path = resolve_path(path)?;
    let raw = RawLibraryFile::open(&path)?;
    let report = query_unknowns(&raw, command)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print!("{report}");
    }
    Ok(())
}

fn print_unknowns_report(path: &Path, report: &UnknownsReport) {
    println!("=== Unknowns & Invariant Analysis: {} ===", path.display());
    if !report.unknown_hsma_sections.is_empty() {
        println!("\n0. Unhandled hsma sections: {}", report.unknown_hsma_sections.len());
        for (subtype, sig, len) in &report.unknown_hsma_sections {
            println!(
                "   - subtype={subtype} ({}) sig={sig:?} ({len} bytes)",
                musicdb::SectionKind::from(*subtype)
            );
        }
    }
    println!("\n1. Unhandled boma subtypes: {}", report.unknown_boma_subtypes.len());
    for (k, v) in &report.unknown_boma_subtypes {
        println!("   - {k}: {v} occurrences");
    }
    println!("\n2. All boma subtypes encountered:");
    for (k, v) in &report.boma_subtype_counts {
        println!("   - {k:<42} : {v}");
    }
    let gc = &report.global_counter_analysis;
    println!("\n3. Global Counter / Runtime ID Analysis:");
    println!(
        "   - Albums: {}, Artists: {} (sum = {})",
        gc.album_count,
        gc.artist_count,
        gc.album_count + gc.artist_count
    );
    println!("   - First itma global_counter : {:?}", gc.first_itma_global_counter);
    println!("   - Last itma global_counter  : {:?}", gc.last_itma_global_counter);
    println!("   - First lpma global_counter : {:?}", gc.first_lpma_global_counter);
    println!("   - Last ipfa global_counter  : {:?}", gc.last_ipfa_global_counter);

    let ic = &report.ipfa_short_id_verification;
    println!("\n4. ipfa Offset 40 == Target Track (itma) Global Counter Check:");
    println!("   - Total ipfa items          : {}", ic.total_ipfa_items);
    println!("   - Matched Track PersistentID: {}", ic.matched_track_persistent_id);
    println!("   - Matched itma.global_counter: {}", ic.matched_itma_global_counter);
    for ex in &ic.mismatched_examples {
        println!("     ! {ex}");
    }

    print_unknown_field_summaries(report);
}

fn print_unknown_field_summaries(report: &UnknownsReport) {
    println!(
        "\n5. Unknown Fields with Non-Zero Data ({} fields):",
        report.nonzero_unknown_fields.len()
    );
    for f in &report.nonzero_unknown_fields {
        let top: Vec<_> = f
            .sample_values
            .iter()
            .take(3)
            .map(|(val, cnt)| format!("{val} (x{cnt})"))
            .collect();
        println!(
            "   - {:<14} {:<28} (off {:<9}): {:>5}/{:<5} non-zero ({} distinct) | top: {:?}",
            f.section,
            f.field_name,
            f.offset_info,
            f.nonzero_instances,
            f.total_instances,
            f.distinct_nonzero_count,
            top
        );
    }
}

fn run_diff(path_a: &Path, path_b: &Path, json: bool) -> Result<()> {
    let raw_a = RawLibraryFile::open(path_a)?;
    let raw_b = RawLibraryFile::open(path_b)?;
    let report = diff_libraries(&raw_a, &raw_b);
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print_diff_header_and_counts(path_a, path_b, &report);
        print_diff_entities(&report);
    }
    Ok(())
}

fn print_diff_header_and_counts(path_a: &Path, path_b: &Path, report: &LibraryDiffReport) {
    println!("=== Library Diff: {} vs {} ===", path_a.display(), path_b.display());
    if !report.hfma_changed_4byte_offsets.is_empty() {
        println!("\nhfma (outer header) 4-byte changes:");
        for (off, va, vb) in &report.hfma_changed_4byte_offsets {
            println!("  offset {:>3}..{:>3}: 0x{va:08X} ({va}) -> 0x{vb:08X} ({vb})", off, off + 4);
        }
    }
    if report.hsma_10_hex_a == report.hsma_10_hex_b {
        println!("\nhsma subtype 10 UNCHANGED ({:?})", report.hsma_10_hex_a);
    } else {
        println!(
            "\nhsma subtype 10 CHANGED:\n  A: {:?}\n  B: {:?}",
            report.hsma_10_hex_a, report.hsma_10_hex_b
        );
    }
    if !report.plma_changed_4byte_offsets.is_empty() || !report.plma_boma_changes.is_empty() {
        println!("\nplma (LibraryMaster) changes:");
        for (off, va, vb) in &report.plma_changed_4byte_offsets {
            println!("  offset {:>3}..{:>3}: 0x{va:08X} ({va}) -> 0x{vb:08X} ({vb})", off, off + 4);
        }
        for bc in &report.plma_boma_changes {
            println!("  * {bc}");
        }
    }
    println!(
        "\nTracks in A: {}, Tracks in B: {}, Common: {}",
        report.tracks_in_a, report.tracks_in_b, report.common_tracks
    );
    if !report.added_tracks.is_empty() {
        println!("Added tracks: {}", report.added_tracks.len());
        for t in report.added_tracks.iter().take(10) {
            println!("  + {t}");
        }
    }
    if !report.removed_tracks.is_empty() {
        println!("Removed tracks: {}", report.removed_tracks.len());
        for t in report.removed_tracks.iter().take(10) {
            println!("  - {t}");
        }
    }
}

fn print_diff_entities(report: &LibraryDiffReport) {
    println!("\nitma 4-byte offsets that changed across common tracks:");
    for (off, cnt) in &report.itma_offset_change_frequencies {
        println!("  offset {:>3}..{:>3}: changed in {cnt} tracks", off, off + 4);
    }
    println!("\nTrackNumerics (boma 0x01) 4-byte offsets that changed across common tracks:");
    for (off, cnt) in &report.track_numerics_offset_change_frequencies {
        println!("  offset {:>3}..{:>3}: changed in {cnt} tracks", off, off + 4);
    }
    if !report.sample_track_diffs.is_empty() {
        println!("\nDetailed Track Diffs ({} tracks):", report.sample_track_diffs.len());
        for td in &report.sample_track_diffs {
            println!("  [Track {}] {:?} - {:?}", td.persistent_id, td.artist, td.title);
            for hl in &td.high_level_changes {
                println!("    hl: {hl}");
            }
            for (off, va, vb) in &td.itma_changed_4byte_offsets {
                println!(
                    "    itma {:>3}..{:>3}: 0x{va:08X} ({va}) -> 0x{vb:08X} ({vb})",
                    off,
                    off + 4
                );
            }
            for (off, va, vb) in &td.numerics_changed_4byte_offsets {
                println!(
                    "    num  {:>3}..{:>3}: 0x{va:08X} ({va}) -> 0x{vb:08X} ({vb})",
                    off,
                    off + 4
                );
            }
            for (off, va, vb) in &td.plays_skips_changed_4byte_offsets {
                println!(
                    "    ps   {:>3}..{:>3}: 0x{va:08X} ({va}) -> 0x{vb:08X} ({vb})",
                    off,
                    off + 4
                );
            }
        }
    }
    if !report.album_diffs.is_empty() {
        println!("\nAlbum (iama) Diffs ({}):", report.album_diffs.len());
        for ad in &report.album_diffs {
            println!("  {ad}");
        }
    }
    if !report.artist_diffs.is_empty() {
        println!("\nArtist (iAma) Diffs ({}):", report.artist_diffs.len());
        for rd in &report.artist_diffs {
            println!("  {rd}");
        }
    }
    if !report.playlist_diffs.is_empty() {
        println!("\nPlaylist (lpma) Diffs ({}):", report.playlist_diffs.len());
        for pd in &report.playlist_diffs {
            println!("  {pd}");
        }
    }
}

fn run_xml_check(musicdb_path: &Path, xml_path: &Path, json: bool) -> Result<()> {
    let raw = RawLibraryFile::open(musicdb_path)?;
    let report = compare_with_itunes_xml(&raw, xml_path)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print_xml_check_report(musicdb_path, xml_path, &report);
    }
    Ok(())
}

#[expect(
    clippy::cast_precision_loss,
    reason = "match percentage display only requires approximate f64 precision"
)]
fn print_xml_check_report(musicdb_path: &Path, xml_path: &Path, report: &XmlComparisonReport) {
    println!(
        "=== iTunes XML Cross-Check: {} vs {} ===",
        musicdb_path.display(),
        xml_path.display()
    );
    println!("Tracks in XML             : {}", report.xml_track_count);
    println!("Tracks in MusicDB         : {}", report.musicdb_track_count);
    println!("Matched by Persistent ID  : {}", report.matched_by_persistent_id);
    println!("\nField Match Rates (exact equality across matched tracks):");
    for (field, (matched, total)) in &report.field_match_counts {
        let pct = if *total > 0 {
            (*matched as f64) * 100.0 / (*total as f64)
        } else {
            0.0
        };
        println!("  - {field:<28}: {matched:>5}/{total:<5} ({pct:>6.2}%)");
    }
}

fn check_framing_issues(raw: &RawLibraryFile) -> Result<()> {
    let issues = raw.validate_framing();
    if issues.is_empty() {
        return Ok(());
    }
    let mut detail = String::new();
    for issue in issues.iter().take(10) {
        use std::fmt::Write as _;
        let _ = writeln!(detail, "  - {issue}");
    }
    if issues.len() > 10 {
        use std::fmt::Write as _;
        let _ = writeln!(detail, "  ... and {} more", issues.len() - 10);
    }
    bail!(
        "validation failed with {} framing issue(s) (pass --no-validate to bypass):\n{detail}",
        issues.len()
    );
}

fn run_decrypt(input: &Path, output: &Path) -> Result<()> {
    ensure_output_not_exists(output)?;
    let raw_bytes = load_raw_musicdb(input)?;
    write_file_atomic_no_clobber(output, &raw_bytes)?;
    println!(
        "Wrote {} raw decrypted/decompressed bytes to {}",
        raw_bytes.len(),
        output.display()
    );
    Ok(())
}

fn run_encrypt(input: &Path, output: &Path, no_validate: bool) -> Result<()> {
    ensure_output_not_exists(output)?;
    eprintln!(
        "Warning: `encrypt` is experimental. Always work on a backup before opening modified .musicdb files in Apple Music."
    );
    if no_validate {
        eprintln!("Warning: --no-validate set; skipping parse and framing checks.");
    }
    let raw_bytes =
        fs::read(input).with_context(|| format!("failed to read raw file {}", input.display()))?;
    if !no_validate {
        let parsed = RawLibraryFile::from_raw_bytes(&raw_bytes).context(
            "input raw bytes failed RawLibraryFile parse validation (pass --no-validate to bypass)",
        )?;
        check_framing_issues(&parsed)?;
    }
    let encrypted = compress_and_encrypt_bytes(&raw_bytes, DEFAULT_MUSICDB_KEY)?;
    write_file_atomic_no_clobber(output, &encrypted)?;
    println!("Wrote {} encrypted .musicdb bytes to {}", encrypted.len(), output.display());
    Ok(())
}

fn read_raw_library_json(input: &IngestInput) -> Result<RawLibraryFile> {
    const DESER_HINT: &str = "failed to deserialize RawLibraryFile JSON (note: enriched dump-raw JSON from enrich-raw.py/jq cannot be ingested; pass unmodified dump-raw JSON)";
    match input {
        IngestInput::File(path) => {
            let file = fs::File::open(path)
                .with_context(|| format!("failed to open JSON input {}", path.display()))?;
            let mut de = serde_json::Deserializer::from_reader(BufReader::new(file));
            let raw = RawLibraryFile::deserialize(&mut de).context(DESER_HINT)?;
            de.end()
                .context("unexpected trailing data after RawLibraryFile JSON")?;
            Ok(raw)
        }
        IngestInput::Stdin => {
            let stdin = io::stdin();
            let mut de = serde_json::Deserializer::from_reader(BufReader::new(stdin.lock()));
            let raw = RawLibraryFile::deserialize(&mut de).context(DESER_HINT)?;
            de.end()
                .context("unexpected trailing data after RawLibraryFile JSON")?;
            Ok(raw)
        }
    }
}

fn run_ingest_raw(
    input: &IngestInput,
    output: &Path,
    encrypt: bool,
    no_validate: bool,
) -> Result<()> {
    ensure_output_not_exists(output)?;
    eprintln!(
        "Warning: `ingest-raw` is experimental. Always work on a backup before opening modified .musicdb files in Apple Music (and keep Library Preferences.musicdb in sync)."
    );
    if no_validate {
        eprintln!("Warning: --no-validate set; skipping framing and binary re-parse checks.");
    }
    let raw = read_raw_library_json(input)?;
    if !no_validate {
        check_framing_issues(&raw)?;
    }
    let raw_bytes = raw.to_raw_bytes()?;
    if !no_validate {
        RawLibraryFile::from_raw_bytes(&raw_bytes).context(
            "serialized bytes failed structural re-parse verification (pass --no-validate to bypass)",
        )?;
    }
    if encrypt {
        let encrypted = compress_and_encrypt_bytes(&raw_bytes, DEFAULT_MUSICDB_KEY)?;
        write_file_atomic_no_clobber(output, &encrypted)?;
        println!("Wrote {} encrypted .musicdb bytes to {}", encrypted.len(), output.display());
    } else {
        write_file_atomic_no_clobber(output, &raw_bytes)?;
        println!("Wrote {} raw binary bytes to {}", raw_bytes.len(), output.display());
    }
    Ok(())
}

fn run_scripts(filename: Option<EmbeddedScript>, output: Option<&Path>) -> Result<()> {
    let Some(script) = filename else {
        if output.is_some() {
            bail!(
                "`-o/--output` requires an embedded filename (run `musicdb scripts` to list files)"
            );
        }
        println!("Embedded scripts (prints to stdout by default, or pass `-o <FILE>`):");
        for script in EmbeddedScript::ALL {
            println!("  {:<26} {}", script.name(), script.description());
        }
        return Ok(());
    };
    if let Some(out_path) = output {
        write_file_atomic_no_clobber(out_path, script.contents().as_bytes())?;
        println!(
            "Wrote {} ({} bytes) to {}",
            script.name(),
            script.contents().len(),
            out_path.display()
        );
    } else {
        print!("{}", script.contents());
    }
    Ok(())
}

fn run_export_json(input: &Path, output: Option<&Path>, compact: bool) -> Result<()> {
    if let Some(out_path) = output {
        ensure_output_not_exists(out_path)?;
    }
    let lib = Library::open(input)?;
    let json_str = if compact {
        lib.to_export_json_compact()?
    } else {
        lib.to_export_json_pretty()?
    };
    if let Some(out_path) = output {
        eprintln!(
            "Note: Exporting library data to {} (includes account IDs and purchaser metadata from Library.musicdb).",
            out_path.display()
        );
        write_file_atomic_no_clobber(out_path, json_str.as_bytes())?;
        println!("Exported library JSON to {}", out_path.display());
    } else {
        println!("{json_str}");
    }
    Ok(())
}

fn run_export_sqlite(input: &Path, output: &Path) -> Result<()> {
    ensure_output_not_exists(output)?;
    let lib = Library::open(input)?;
    eprintln!(
        "Note: Exporting library data to {} (includes account IDs and purchaser metadata from Library.musicdb).",
        output.display()
    );
    lib.export_sqlite(output)?;
    println!(
        "Exported SQLite database ({} tracks, {} albums, {} artists, {} playlists, {} social profiles) to {}",
        lib.tracks.len(),
        lib.albums.len(),
        lib.artists.len(),
        lib.playlists.len(),
        lib.social_profiles.len(),
        output.display()
    );
    Ok(())
}

fn run_dump_raw_symbols(output: Option<&Path>, compact: bool) -> Result<()> {
    if let Some(out_path) = output {
        ensure_output_not_exists(out_path)?;
    }
    let symbols = analysis::build_wire_symbols();
    let json_str = if compact {
        serde_json::to_string(&symbols)?
    } else {
        serde_json::to_string_pretty(&symbols)?
    };
    if let Some(out_path) = output {
        write_file_atomic_no_clobber(out_path, json_str.as_bytes())?;
        println!("Wrote wire symbol catalog JSON to {}", out_path.display());
    } else {
        println!("{json_str}");
    }
    Ok(())
}

fn check_dump_raw_destination(
    output: Option<&Path>,
    allow_tty_stdout: bool,
    stdout_is_terminal: bool,
) -> Result<()> {
    if let Some(out_path) = output {
        ensure_output_not_exists(out_path)?;
    } else if !allow_tty_stdout && stdout_is_terminal {
        bail!(
            "refusing to write large raw Layer-1 JSON to an interactive terminal: pass `-o/--output <FILE>`, pipe stdout, or pass `--stdout`"
        );
    }
    Ok(())
}

fn run_dump_raw(
    input: &Path,
    output: Option<&Path>,
    allow_tty_stdout: bool,
    compact: bool,
) -> Result<()> {
    check_dump_raw_destination(output, allow_tty_stdout, io::stdout().is_terminal())?;
    let raw = RawLibraryFile::open(input)?;
    let json_str = if compact {
        raw.to_json_compact()?
    } else {
        raw.to_json_pretty()?
    };
    if let Some(out_path) = output {
        eprintln!(
            "Note: Dumping raw Layer-1 library AST to {} (includes account IDs and purchaser metadata from Library.musicdb).",
            out_path.display()
        );
        write_file_atomic_no_clobber(out_path, json_str.as_bytes())?;
        println!("Dumped raw Layer-1 library JSON to {}", out_path.display());
    } else {
        println!("{json_str}");
    }
    Ok(())
}

fn run_query_playlist(input: &Path, query: Option<&str>, json: bool) -> Result<()> {
    let lib = Library::open(input)?;
    let Some(query) = query else {
        if json {
            println!("{}", serde_json::to_string_pretty(&lib.playlists)?);
        } else {
            println!("=== Playlists ({}) ===", lib.playlists.len());
            for pl in &lib.playlists {
                println!(
                    "  [{}] kind={:<13?} sys={:<18?} dist_raw={:<3} folder={:<5} smart={:<5} master={:<5} parent={:<16} tracks={:<5} name={:?}",
                    pl.persistent_id,
                    pl.kind,
                    pl.system_kind,
                    pl.system_kind.raw(),
                    pl.is_folder,
                    pl.is_smart,
                    pl.is_master,
                    pl.parent_persistent_id
                        .map_or_else(|| "-".to_string(), |id| id.to_string()),
                    pl.declared_track_count,
                    pl.name.as_deref().unwrap_or("<unnamed>")
                );
            }
        }
        return Ok(());
    };
    let pl = lib
        .playlist_by_id(query)
        .or_else(|| lib.playlist_by_name(query))
        .or_else(|| {
            let q = query.to_lowercase();
            lib.playlists
                .iter()
                .find(|p| p.name.as_deref().is_some_and(|n| n.to_lowercase().contains(&q)))
        })
        .ok_or_else(|| anyhow::anyhow!("No playlist matching {query:?} found"))?;
    if json {
        println!("{}", serde_json::to_string_pretty(pl)?);
    } else {
        print_playlist_details(&lib, pl);
    }
    Ok(())
}

fn print_playlist_details(lib: &Library, pl: &Playlist) {
    println!(
        "=== Playlist: {:?} ({}) ===",
        pl.name.as_deref().unwrap_or("<unnamed>"),
        pl.persistent_id
    );
    println!("Kind                  : {:?}", pl.kind);
    println!(
        "Parent Persistent ID  : {}",
        pl.parent_persistent_id
            .map_or_else(|| "<root>".to_string(), |id| id.to_string())
    );
    println!("Share Mode            : {:?}", pl.share_mode);
    println!("Show in Profile/Search: {}", pl.show_in_profile_and_search);
    println!("Suggestion Flag       : {:?}", pl.suggestion_flag);
    if let Some(desc) = &pl.description {
        println!("Description           : {desc}");
    }
    if let Some(vp) = &pl.view_preferences {
        println!(
            "View Preferences      : view_as={:?}, sort_field={:?}, ascending={:?}",
            vp.view_as, vp.sort_field, vp.sort_ascending
        );
    }
    if !pl.child_playlist_persistent_ids.is_empty() {
        println!(
            "Child Playlists ({})  : {:?}",
            pl.child_playlist_persistent_ids.len(),
            pl.child_playlist_persistent_ids
        );
    }
    if let Some(sp) = &pl.smart_playlist {
        println!(
            "\nSmart Playlist Config : live_updating={}, match_rules={}, only_checked={}, is_genius={}",
            sp.live_updating, sp.match_rules, sp.match_only_checked_items, sp.is_genius
        );
        if let Some(lim) = &sp.limit {
            println!(
                "Limit                 : {} {:?} selected by {:?}",
                lim.count, lim.unit, lim.selection
            );
        }
        if let Some(group) = &sp.rule_group {
            let neg = if group.negated { "NOT " } else { "" };
            println!("Rule Tree ({neg}Match {:?}):", group.conjunction);
            print_smart_rule_group(group, 1);
        }
    }
    let tracks: Vec<_> = lib.playlist_tracks(pl).collect();
    println!("\nTracks ({}):", tracks.len());
    for (i, t) in tracks.iter().take(50).enumerate() {
        println!(
            "  {:>3}. [{}] {:?} - {:?} ({:?})",
            i + 1,
            t.persistent_id,
            t.artist.as_deref().unwrap_or(""),
            t.title.as_deref().unwrap_or(""),
            t.album.as_deref().unwrap_or("")
        );
    }
    if tracks.len() > 50 {
        println!("  ... ({} more tracks)", tracks.len() - 50);
    }
}

fn run_query_track(input: &Path, query: &str, json: bool) -> Result<()> {
    let lib = Library::open(input)?;
    let matches: Vec<_> = if let Some(exact) = lib.track_by_id(query) {
        vec![exact]
    } else {
        let q = query.to_lowercase();
        lib.tracks
            .iter()
            .filter(|t| {
                t.title.as_deref().is_some_and(|s| s.to_lowercase().contains(&q))
                    || t.artist.as_deref().is_some_and(|s| s.to_lowercase().contains(&q))
                    || t.album.as_deref().is_some_and(|s| s.to_lowercase().contains(&q))
            })
            .collect()
    };
    if json {
        println!("{}", serde_json::to_string_pretty(&matches)?);
    } else {
        println!("Found {} matching track(s) for {query:?}:", matches.len());
        for t in matches.iter().take(25) {
            println!(
                "  [{}] {:?} - {:?} (Album: {:?}, Stars: {}, Cloud: {:?}, UnsyncedLocal: {})",
                t.persistent_id,
                t.artist.as_deref().unwrap_or(""),
                t.title.as_deref().unwrap_or(""),
                t.album.as_deref().unwrap_or(""),
                t.stars(),
                t.cloud_status,
                t.has_unsynced_local_changes
            );
        }
    }
    Ok(())
}

fn run_plist(path: &Path) -> Result<()> {
    let val = plist::Value::from_file(path)?;
    println!("{val:#?}");
    Ok(())
}

fn run_donate_library(path: Option<&Path>, output: &Path, yes: bool) -> Result<()> {
    ensure_output_not_exists(output)?;
    let bundle_dir = if let Some(user_path) = path {
        find_musiclibrary_bundle(user_path).ok_or_else(|| {
            anyhow::anyhow!(
                "Could not find an Apple Music .musiclibrary bundle inside {}",
                user_path.display()
            )
        })?
    } else {
        discover_default_library_path().ok_or_else(|| {
            anyhow::anyhow!(
                "Could not auto-discover a default Apple Music Library in your Music directory. Please specify a path."
            )
        })?
    };

    if !yes
        && !prompt_yes_no(&format!(
            "Found Apple Music Library at {:?}.\nNote: Library.musicdb contains purchaser names/emails and Apple account IDs.\nPackage metadata into {:?}?",
            bundle_dir.display(),
            output.display()
        ))?
    {
        println!("Aborted.");
        return Ok(());
    }
    if yes {
        eprintln!(
            "Note: Packaging library metadata from {} into {} (includes purchaser names/emails and Apple account IDs).",
            bundle_dir.display(),
            output.display()
        );
    }

    let report = package_donated_library(&bundle_dir, output)?;
    println!(
        "Created {} ({} bytes, {} files):",
        report.output_path.display(),
        report.archive_size_bytes,
        report.archived_paths.len()
    );
    for p in &report.archived_paths {
        println!("  + {p}");
    }
    offer_previous_libraries_donation(&bundle_dir, output, yes)
}

fn offer_previous_libraries_donation(bundle_dir: &Path, output: &Path, yes: bool) -> Result<()> {
    let Some(prev_dir) = find_previous_libraries_for_bundle(bundle_dir) else {
        return Ok(());
    };
    let prev_bundles = list_previous_library_bundles(&prev_dir);
    if prev_bundles.is_empty() {
        return Ok(());
    }
    let prev_output = output
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(DEFAULT_DONATED_PREVIOUS_LIBRARIES_ARCHIVE);
    let should_donate_prev = if yes {
        true
    } else {
        prompt_yes_no(&format!(
            "\nFound {} previous library snapshot(s) in {:?}. Donate them into {:?} as well?",
            prev_bundles.len(),
            prev_dir.display(),
            prev_output.display()
        ))?
    };

    if should_donate_prev {
        ensure_output_not_exists(&prev_output)?;
        let prev_report = package_donated_previous_libraries(&prev_dir, &prev_output)?;
        println!(
            "Created {} ({} bytes, {} bundles, {} files):",
            prev_report.output_path.display(),
            prev_report.archive_size_bytes,
            prev_report.bundle_count,
            prev_report.archived_paths.len()
        );
        for p in &prev_report.archived_paths {
            println!("  + {p}");
        }
    }
    Ok(())
}

fn run_donate_previous_libraries(path: Option<&Path>, output: &Path, yes: bool) -> Result<()> {
    ensure_output_not_exists(output)?;
    let prev_dir = if let Some(user_path) = path {
        find_previous_libraries_dir(user_path).ok_or_else(|| {
            anyhow::anyhow!(
                "Could not find a 'Previous Libraries' folder with .musiclibrary bundles inside {}",
                user_path.display()
            )
        })?
    } else {
        discover_default_previous_libraries_path().ok_or_else(|| {
            anyhow::anyhow!(
                "Could not auto-discover a 'Previous Libraries' folder in your Music directory. Please specify a path."
            )
        })?
    };

    let count = list_previous_library_bundles(&prev_dir).len();
    if !yes
        && !prompt_yes_no(&format!(
            "Found {count} previous library snapshot(s) in {:?}.\nNote: Library.musicdb contains purchaser names/emails and Apple account IDs.\nPackage metadata into {:?}?",
            prev_dir.display(),
            output.display()
        ))?
    {
        println!("Aborted.");
        return Ok(());
    }
    if yes {
        eprintln!(
            "Note: Packaging {count} previous library snapshot(s) from {} into {} (includes purchaser names/emails and Apple account IDs).",
            prev_dir.display(),
            output.display()
        );
    }

    let report = package_donated_previous_libraries(&prev_dir, output)?;
    println!(
        "Created {} ({} bytes, {} bundles, {} files):",
        report.output_path.display(),
        report.archive_size_bytes,
        report.bundle_count,
        report.archived_paths.len()
    );
    for p in &report.archived_paths {
        println!("  + {p}");
    }
    Ok(())
}

fn run_completions(shell: Shell) {
    let mut cmd = Cli::command();
    let bin_name = cmd.get_name().to_string();
    generate(shell, &mut cmd, bin_name, &mut io::stdout());
}

fn print_smart_rule_group(group: &musicdb::SmartRuleGroup, indent: usize) {
    let pad = "  ".repeat(indent);
    for node in &group.rules {
        match node {
            musicdb::SmartRuleNode::Group(sub) => {
                let neg = if sub.negated { "NOT " } else { "" };
                println!("{pad}[Nested Group: {neg}Match {:?}]", sub.conjunction);
                print_smart_rule_group(sub, indent + 1);
            }
            musicdb::SmartRuleNode::Condition(cond) => {
                println!("{pad}- {}", cond.description);
            }
            other => {
                unreachable!("unhandled SmartRuleNode variant in print_smart_rule_group: {other:?}")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_query_unknowns_parsing() {
        let cli = Cli::try_parse_from([
            "musicdb",
            "query-unknowns",
            "-f",
            "iama.unk_28",
            "--only-zeros",
            "--examples",
            "10",
            "--tracks",
            "3",
            "--json",
        ])
        .unwrap();
        match cli.command {
            Commands::QueryUnknowns(args) => {
                assert!(args.path.is_none());
                assert_eq!(args.field.as_deref(), Some("iama.unk_28"));
                assert!(args.entity.is_none());
                assert!(args.value.is_none());
                assert!(!args.nonzero);
                assert!(!args.include_zero);
                assert!(args.only_zeros);
                assert_eq!(args.examples, Some(10));
                assert!(!args.all);
                assert_eq!(args.tracks, Some(3));
                assert!(!args.flat);
                assert!(!args.list_fields);
                assert!(args.json);
            }
            _ => panic!("expected QueryUnknowns"),
        }
    }

    #[test]
    fn cli_query_unknowns_validation() {
        let cli_entity = Cli::try_parse_from([
            "musicdb",
            "query-unknowns",
            "lib.musicdb",
            "-e",
            "album:Moving",
        ])
        .unwrap();
        assert!(matches!(
            cli_entity.command,
            Commands::QueryUnknowns(QueryUnknownsArgs {
                path: Some(_),
                entity: Some(_),
                ..
            })
        ));

        let cli_list = Cli::try_parse_from([
            "musicdb",
            "query-unknowns",
            "--list-fields",
            "-f",
            "iama.*",
            "--only-zeros",
        ])
        .unwrap();
        assert!(matches!(
            cli_list.command,
            Commands::QueryUnknowns(QueryUnknownsArgs {
                list_fields: true,
                only_zeros: true,
                field: Some(_),
                ..
            })
        ));

        assert!(Cli::try_parse_from(["musicdb", "query-unknowns"]).is_err());
    }

    #[test]
    fn cli_query_unknowns_flag_conflicts() {
        let bad_flag_combos: &[(&str, &[&str])] = &[
            (
                "--nonzero + --include-zero",
                &["-f", "iama.unk_28", "--nonzero", "--include-zero"],
            ),
            ("--nonzero + --only-zeros", &["-f", "iama.unk_28", "--nonzero", "--only-zeros"]),
            (
                "--include-zero + --only-zeros",
                &["-f", "iama.unk_28", "--include-zero", "--only-zeros"],
            ),
            ("--value + --only-zeros", &["-f", "iama.unk_28", "-v", "0", "--only-zeros"]),
            ("--value + --nonzero", &["-f", "iama.unk_28", "-v", "2", "--nonzero"]),
            ("--examples + --all", &["-f", "iama.unk_28", "--examples", "5", "--all"]),
            ("--tracks + --all", &["-f", "iama.unk_28", "--tracks", "5", "--all"]),
            ("--list-fields + --value", &["--list-fields", "-v", "2"]),
            ("--list-fields + --include-zero", &["--list-fields", "--include-zero"]),
            ("--list-fields + --flat", &["--list-fields", "--flat"]),
            ("--list-fields + --examples", &["--list-fields", "--examples", "5"]),
            ("--list-fields + --tracks", &["--list-fields", "--tracks", "5"]),
            ("--list-fields + --all", &["--list-fields", "--all"]),
        ];
        for (desc, extra) in bad_flag_combos {
            let mut argv = vec!["musicdb", "query-unknowns"];
            argv.extend_from_slice(extra);
            assert!(Cli::try_parse_from(argv).is_err(), "{desc} must be rejected by clap");
        }
    }

    #[test]
    fn embedded_scripts_cover_every_file_in_scripts_dir() {
        let scripts_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts");
        let mut disk_files: Vec<String> = fs::read_dir(&scripts_dir)
            .expect("read scripts/")
            .map(|entry| {
                entry
                    .expect("scripts entry")
                    .file_name()
                    .into_string()
                    .expect("utf-8 filename")
            })
            .collect();
        disk_files.sort();

        let mut embedded: Vec<String> =
            EmbeddedScript::ALL.iter().map(|s| s.name().to_owned()).collect();
        embedded.sort();
        assert_eq!(
            embedded, disk_files,
            "EmbeddedScript::ALL in src/main.rs must match every file in scripts/ 1:1"
        );

        let cli_cmd = Cli::command();
        let scripts_cmd = cli_cmd.find_subcommand("scripts").expect("scripts subcommand");
        let mut clap_subcommands: Vec<String> = scripts_cmd
            .get_subcommands()
            .map(|c| c.get_name().to_owned())
            .collect();
        clap_subcommands.sort();
        assert_eq!(
            clap_subcommands, embedded,
            "clap `scripts` subcommands must match EmbeddedScript::ALL 1:1"
        );
    }

    #[test]
    fn dump_raw_destination_guards_interactive_terminal() {
        let dir = tempfile::tempdir().unwrap();
        let existing = dir.path().join("exists.json");
        fs::write(&existing, b"{}").unwrap();
        let fresh = dir.path().join("fresh.json");

        assert!(check_dump_raw_destination(None, false, true).is_err());
        assert!(check_dump_raw_destination(None, true, true).is_ok());
        assert!(check_dump_raw_destination(None, false, false).is_ok());
        assert!(check_dump_raw_destination(Some(&fresh), false, true).is_ok());
        assert!(check_dump_raw_destination(Some(&existing), false, false).is_err());
    }

    #[test]
    fn cli_ingest_encrypt_decrypt_dump_raw_and_scripts_flag_validation() {
        // Valid forms
        assert!(
            Cli::try_parse_from(["musicdb", "decrypt", "-i", "in.musicdb", "-o", "out.bin"])
                .is_ok()
        );
        assert!(
            Cli::try_parse_from([
                "musicdb",
                "encrypt",
                "-i",
                "in.bin",
                "-o",
                "out.musicdb",
                "--no-validate",
            ])
            .is_ok()
        );
        assert!(
            Cli::try_parse_from(["musicdb", "ingest-raw", "-i", "raw.json", "-o", "out.bin"])
                .is_ok()
        );
        assert!(
            Cli::try_parse_from([
                "musicdb",
                "ingest-raw",
                "--stdin",
                "--encrypt",
                "--no-validate",
                "-o",
                "out.musicdb",
            ])
            .is_ok()
        );
        assert!(Cli::try_parse_from(["musicdb", "dump-raw", "in.musicdb", "--stdout"]).is_ok());
        assert!(Cli::try_parse_from(["musicdb", "scripts"]).is_ok());
        assert!(Cli::try_parse_from(["musicdb", "scripts", "enrich-raw.jq"]).is_ok());
        assert!(
            Cli::try_parse_from(["musicdb", "scripts", "enrich-raw.py", "-o", "out.py"]).is_ok()
        );
        // `docs` alias
        assert!(Cli::try_parse_from(["musicdb", "docs"]).is_ok());
        assert!(Cli::try_parse_from(["musicdb", "docs", "enrich-raw.jq"]).is_ok());
        assert!(Cli::try_parse_from(["musicdb", "docs", "enrich-raw.py", "-o", "out.py"]).is_ok());

        // Rejected invalid combinations
        let invalid: &[(&str, &[&str])] = &[
            ("decrypt positional args", &["decrypt", "in.musicdb", "out.bin"]),
            ("encrypt missing -o", &["encrypt", "-i", "in.bin"]),
            ("ingest-raw missing input", &["ingest-raw", "-o", "out.bin"]),
            ("ingest-raw missing -o", &["ingest-raw", "-i", "raw.json"]),
            (
                "ingest-raw both -i and --stdin",
                &["ingest-raw", "-i", "raw.json", "--stdin", "-o", "out.bin"],
            ),
            (
                "dump-raw both -o and --stdout",
                &["dump-raw", "in.musicdb", "-o", "out.json", "--stdout"],
            ),
            ("scripts unknown filename", &["scripts", "nope.txt"]),
            ("scripts removed --stdout flag", &["scripts", "enrich-raw.jq", "--stdout"]),
            ("docs alias unknown filename", &["docs", "nope.txt"]),
        ];
        for (desc, args) in invalid {
            let mut argv = vec!["musicdb"];
            argv.extend_from_slice(args);
            assert!(Cli::try_parse_from(argv).is_err(), "{desc} must be rejected by clap");
        }
        assert!(
            run_scripts(None, Some(Path::new("out.py"))).is_err(),
            "scripts -o without filename must be rejected"
        );
    }
}
