//! Optional ad-hoc reverse-engineering probes and corpus experiments (`--features adhoc`).
//!
//! Each probe lives in its own submodule here and is exposed under `musicdb adhoc <probe>` so
//! general-purpose user builds (without `--features adhoc`) do not compile them and individual
//! probes can be run without re-running unrelated corpus scans.

use std::path::PathBuf;

use anyhow::Result;
use clap::Subcommand;

pub(crate) mod corpus_audit;
pub(crate) mod export_2026;
pub(crate) mod migration_24_1;
pub(crate) mod offline_sweep;

#[derive(Subcommand)]
pub(crate) enum AdhocCommand {
    /// Run corpus verification across .musicdb snapshots and optional iTunes XML
    CorpusAudit {
        /// Directories or .musicdb files to scan recursively
        #[arg(required = true)]
        paths: Vec<PathBuf>,
        /// Optional path to iTunes Music Library.xml for timestamp verification
        #[arg(long)]
        xml: Option<PathBuf>,
        /// Optional pair of snapshots across a timezone change (`A` then `B`)
        #[arg(long, num_args = 2)]
        tz_pair: Option<Vec<PathBuf>>,
    },
    /// Correlate Library.musicdb against Apple Data Export 2026 JSON files
    Export2026 {
        /// Primary Library.musicdb path
        db_path: PathBuf,
        /// Directory containing Apple Music Library *.json files
        export_dir: PathBuf,
        /// Optional extra Library.musicdb paths for timeline inspection
        #[arg(long)]
        extra: Vec<PathBuf>,
    },
    /// Analyze the 2026-12-13 offline trailer & enum sweep campaign snapshots
    OfflineSweep {
        /// Campaign snapshot root directory (containing `00_baseline`..`10b_*`)
        campaign_dir: PathBuf,
    },
    /// Dissect format 23.1 -> 24.1 (and TV 21.40 -> 24.1) migration diffs
    Migration241 {
        /// Pre-migration library path
        old_path: PathBuf,
        /// Post-migration library path
        new_path: PathBuf,
        /// Optional timeline libraries for 1-line invariant summaries
        #[arg(long)]
        timeline: Vec<PathBuf>,
    },
}

pub(crate) fn run(command: AdhocCommand) -> Result<()> {
    match command {
        AdhocCommand::CorpusAudit {
            paths,
            xml,
            tz_pair,
        } => {
            let pair = tz_pair
                .as_deref()
                .and_then(|v| Some((v.first()?.as_path(), v.get(1)?.as_path())));
            let report = corpus_audit::run_corpus_audit(&paths, xml.as_deref(), pair)?;
            print!("{report}");
            Ok(())
        }
        AdhocCommand::Export2026 {
            db_path,
            export_dir,
            extra,
        } => export_2026::run_export_2026(&db_path, &export_dir, &extra),
        AdhocCommand::OfflineSweep { campaign_dir } => {
            offline_sweep::run_offline_sweep(&campaign_dir)
        }
        AdhocCommand::Migration241 {
            old_path,
            new_path,
            timeline,
        } => migration_24_1::run_migration_24_1(&old_path, &new_path, &timeline),
    }
}
