//! `freemux`: MCP stdio server (default), CLI and TUI.

fn main() -> anyhow::Result<std::process::ExitCode> {
    freemux::start(freemux::Entry::Freemux)
}
