//! Turns a stop request from the user or the OS (Ctrl+C, `SIGTERM`, a closed terminal) into the
//! cancellation every run already understands, so workers end and temporary worktrees are removed.

use std::future::Future;

use tokio::sync::watch;

/// Exit code of a run ended by a stop request (128 + `SIGINT`, as shells report it).
pub(crate) const INTERRUPTED: u8 = 130;

/// Resolves when freemux is asked to stop.
pub(crate) async fn requested() {
    #[cfg(unix)]
    {
        use std::io::IsTerminal;
        use tokio::signal::unix::{SignalKind, signal};

        // `nohup` asks for hangups to be ignored, and listening would undo that. It never
        // leaves stderr on a terminal, which tells the two cases apart.
        let mut hangup = std::io::stderr()
            .is_terminal()
            .then(|| signal(SignalKind::hangup()).ok())
            .flatten();
        let mut terminate = signal(SignalKind::terminate()).ok();
        tokio::select! {
            () = interrupt() => {}
            () = received(terminate.as_mut()) => {}
            () = received(hangup.as_mut()) => {}
        }
    }
    #[cfg(not(unix))]
    interrupt().await;
}

async fn interrupt() {
    if tokio::signal::ctrl_c().await.is_err() {
        // No handler could be installed: the default action of Ctrl+C still applies.
        std::future::pending::<()>().await;
    }
}

#[cfg(unix)]
async fn received(signal: Option<&mut tokio::signal::unix::Signal>) {
    if let Some(signal) = signal
        && signal.recv().await.is_some()
    {
        return;
    }
    std::future::pending::<()>().await;
}

/// Run `work`, cancelling it through its channel when freemux is asked to stop. Returns the
/// result and whether that happened. A second request exits at once, without cleaning up.
pub(crate) async fn cancellable<T, F>(work: impl FnOnce(watch::Receiver<bool>) -> F) -> (T, bool)
where
    F: Future<Output = T>,
{
    let (output, interrupted) = cancel_when(requested(), requested, work).await;
    match output {
        Some(output) => (output, interrupted),
        None => std::process::exit(INTERRUPTED.into()),
    }
}

/// [`cancellable`] with the stop requests passed in. `None` means a second request arrived
/// before `work` had finished cleaning up.
async fn cancel_when<T, F, S>(
    first: impl Future<Output = ()>,
    second: impl FnOnce() -> S,
    work: impl FnOnce(watch::Receiver<bool>) -> F,
) -> (Option<T>, bool)
where
    F: Future<Output = T>,
    S: Future<Output = ()>,
{
    let (cancel_tx, cancel_rx) = watch::channel(false);
    let work = work(cancel_rx);
    tokio::pin!(work);

    tokio::select! {
        output = &mut work => return (Some(output), false),
        () = first => {}
    }

    eprintln!("[freemux] stopping workers and cleaning up (Ctrl+C again to quit now)");
    let _ = cancel_tx.send(true);
    tokio::select! {
        output = &mut work => (Some(output), true),
        () = second() => (None, true),
    }
}

#[cfg(test)]
mod tests {
    use std::future::{pending, ready};

    use super::*;

    #[tokio::test]
    async fn undisturbed_work_finishes_normally() {
        let (out, interrupted) = cancel_when(pending(), pending::<()>, |_cancel| async { 7 }).await;
        assert_eq!((out, interrupted), (Some(7), false));
    }

    #[tokio::test]
    async fn stop_request_cancels_the_work_and_waits_for_its_cleanup() {
        let (out, interrupted) = cancel_when(ready(()), pending::<()>, |mut cancel| async move {
            cancel.wait_for(|c| *c).await.unwrap();
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            "cleaned up"
        })
        .await;
        assert_eq!((out, interrupted), (Some("cleaned up"), true));
    }

    #[tokio::test]
    async fn second_stop_request_does_not_wait_for_cleanup() {
        let (out, interrupted) =
            cancel_when(ready(()), || ready(()), |_cancel| pending::<()>()).await;
        assert_eq!((out, interrupted), (None, true));
    }
}
