#![windows_subsystem = "windows"]

//! Entry point for `ffpr-agent` (`ffpr-agent.exe` on Windows).

use std::process::ExitCode;
use std::sync::Arc;

use ffpr_agent::entry::FfprEntry;

fn main() -> ExitCode {
    agp_host::run_host_main(Arc::new(FfprEntry::new()))
}
