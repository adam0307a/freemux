//! `freemux`: MCP stdio server (default), CLI and TUI.

#[tokio::main]
async fn main() -> anyhow::Result<std::process::ExitCode> {
    freemux::run(freemux::Entry::Freemux).await
}
