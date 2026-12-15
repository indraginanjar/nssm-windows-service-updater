use clap::Parser;
use nwsu_core::cli::{Cli, execute};
use nwsu_core::logging;
use nwsu_core::system::RealSystem;
use std::io::{BufRead, stdin, stdout};

fn main() {
    let cli = Cli::parse();
    if let Some(w) = logging::init(&cli.log_options()) {
        eprintln!("warning: {w}");
    }
    tracing::info!(command = ?cli.cmd, "nwsu started");
    let result = execute(&cli, &RealSystem, &mut stdout(), &mut stdin().lock());
    let mut code = 0;
    if let Err(e) = result {
        tracing::error!(target: "nwsu_audit", error = %format!("{e:#}"), "nwsu failed");
        eprintln!("error: {e:#}");
        if format!("{e:#}")
            .to_ascii_lowercase()
            .contains("access is denied")
        {
            eprintln!("hint: run from an elevated (Administrator) prompt, or add --elevate");
        }
        code = 1;
    }
    if cli.elevated_child {
        // The elevated copy has its own console window that closes on exit.
        println!("\nPress Enter to close this window...");
        let _ = stdin().lock().read_line(&mut String::new());
    }
    std::process::exit(code);
}
