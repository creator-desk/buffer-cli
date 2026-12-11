use clap::Parser;
use pk_cli_core::{output, CliError};

use bfr::cli::Cli;
use bfr::commands;

fn main() {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(e) => {
            // A refused argument under --json is still one JSON document on
            // stdout; --help and --version are not errors and print as clap
            // prints them.
            let json = std::env::args_os().any(|a| a == "--json");
            if json && e.use_stderr() {
                let rendered = e.render().to_string();
                let first = rendered
                    .lines()
                    .find(|l| !l.trim().is_empty())
                    .unwrap_or("invalid arguments");
                let message = first.trim_start_matches("error: ").to_string();
                std::process::exit(output::fail(&CliError::Usage(message), true));
            }
            e.exit();
        }
    };
    if let Err(e) = commands::run(&cli) {
        std::process::exit(output::fail(&e, cli.common.json));
    }
}
