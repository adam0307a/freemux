//! `fmx`: shortcut for `freemux tui`. Every argument goes to the TUI.

fn main() -> anyhow::Result<std::process::ExitCode> {
    freemux::start(freemux::Entry::Fmx)
}
