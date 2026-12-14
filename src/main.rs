use clap::Parser;
use nwsu_core::cli::{Cli, execute};
use nwsu_core::logging;
use nwsu_core::system::RealSystem;
use std::io::{stdin, stdout};

fn main() {
    let cli = Cli::parse();
    if let Some(w) = logging::init(&cli.log_options()) {
        eprintln!("warning: {w}");
    }
    tracing::info!(command = ?cli.cmd, "nwsu started");
    let result = execute(&cli, &RealSystem, &mut stdout(), &mut stdin().lock());
    if let Err(e) = result {
        tracing::error!(error = %format!("{e:#}"), "nwsu failed");
        eprintln!("error: {e:#}");
        if format!("{e:#}")
            .to_ascii_lowercase()
            .contains("access is denied")
        {
            eprintln!("hint: run from an elevated (Administrator) prompt");
        }
        std::process::exit(1);
    }
}
