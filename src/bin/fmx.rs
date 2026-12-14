//! `fmx`: shortcut for `freemux tui`. Every argument goes to the TUI.

#[tokio::main]
async fn main() -> anyhow::Result<std::process::ExitCode> {
    freemux::run(freemux::Entry::Fmx).await
}
