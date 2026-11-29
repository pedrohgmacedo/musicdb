//! Optional ad-hoc reverse-engineering probes and corpus experiments (`--features adhoc`).
//!
//! Each probe lives in its own submodule here and is exposed under `musicdb adhoc <probe>` so
//! general-purpose user builds (without `--features adhoc`) do not compile them and individual
//! probes can be run without re-running unrelated corpus scans.

use std::path::PathBuf;

use anyhow::Result;
use clap::Subcommand;

pub(crate) mod corpus_audit;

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
    }
}
