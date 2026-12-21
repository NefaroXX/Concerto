//! Own the runner future until it completes or its cancellation grace expires.
//! A detached timeout task can race a completed run and cannot stop a stalled
//! connector that never observes its cancellation token.

use std::future::{pending, Future};
use std::time::Duration;

use concerto_core::CancellationToken;

const CLEANUP_GRACE: Duration = Duration::from_secs(10);

pub(super) enum Stop {
    Timeout,
    Interrupt,
    #[cfg(unix)]
    Terminate,
    SignalError(std::io::Error),
}

impl Stop {
    pub(super) fn description(&self) -> (&'static str, i32, String) {
        match self {
            Self::Timeout => {
                ("timeout", super::EXIT_TIMEOUT, "run exceeded the configured --timeout".into())
            }
            Self::Interrupt => ("cancelled", 130, "run interrupted by Ctrl+C".into()),
            #[cfg(unix)]
            Self::Terminate => ("cancelled", 143, "run stopped by SIGTERM".into()),
            Self::SignalError(error) => {
                ("error", super::EXIT_ERROR, format!("could not monitor process signals: {error}"))
            }
        }
    }
}

pub(super) async fn signal() -> Stop {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut terminate = match signal(SignalKind::terminate()) {
            Ok(signal) => signal,
            Err(error) => return Stop::SignalError(error),
        };
        tokio::select! {
            result = tokio::signal::ctrl_c() => result.map_or_else(Stop::SignalError, |()| Stop::Interrupt),
            _ = terminate.recv() => Stop::Terminate,
        }
    }
    #[cfg(not(unix))]
    {
        tokio::signal::ctrl_c().await.map_or_else(Stop::SignalError, |()| Stop::Interrupt)
    }
}

pub(super) enum Exit<T> {
    Finished(T),
    Stopped(Stop, Option<T>),
}

async fn deadline(timeout: Option<Duration>) {
    match timeout {
        Some(duration) => tokio::time::sleep(duration).await,
        None => pending().await,
    }
}

pub(super) async fn supervise<T>(
    run: impl Future<Output = T>,
    cancel: CancellationToken,
    timeout: Option<Duration>,
    signal: impl Future<Output = Stop>,
) -> Exit<T> {
    tokio::pin!(run);
    // Register signals before the runner can send a request. Never start the
    // runner during cleanup if registration failed or a signal is already due.
    let mut started = false;
    let stop = tokio::select! {
        biased;
        stop = signal => stop,
        () = deadline(timeout) => Stop::Timeout,
        result = async { started = true; (&mut run).await } => return Exit::Finished(result),
    };
    cancel.cancel();
    if !started {
        return Exit::Stopped(stop, None);
    }
    // A late successful result carries evidence but cannot erase a deadline.
    let settled = tokio::time::timeout(CLEANUP_GRACE, &mut run).await.ok();
    Exit::Stopped(stop, settled)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn cancellation_has_a_bound_even_when_the_runner_ignores_the_token() {
        let cancel = CancellationToken::new();
        let started = tokio::time::Instant::now();
        let limit = Duration::from_secs(2);
        let exit = supervise(pending::<()>(), cancel.clone(), Some(limit), pending()).await;
        assert!(matches!(exit, Exit::Stopped(Stop::Timeout, None)));
        assert!(cancel.is_cancelled());
        assert_eq!(started.elapsed(), limit + CLEANUP_GRACE);
    }

    #[tokio::test(start_paused = true)]
    async fn late_results_cannot_turn_a_deadline_into_success() {
        let cancel = CancellationToken::new();
        let run = async {
            cancel.cancelled().await;
            42
        };
        let exit = supervise(run, cancel.clone(), Some(Duration::from_secs(2)), pending()).await;
        assert!(matches!(exit, Exit::Stopped(Stop::Timeout, Some(42))));
    }

    #[tokio::test(start_paused = true)]
    async fn completed_runs_leave_no_pending_timer() {
        let cancel = CancellationToken::new();
        let limit = Duration::from_secs(2);
        let exit = supervise(async { 42 }, cancel.clone(), Some(limit), pending()).await;
        assert!(matches!(exit, Exit::Finished(42)));
        tokio::time::advance(limit + CLEANUP_GRACE).await;
        assert!(!cancel.is_cancelled());
    }

    #[tokio::test]
    async fn early_signal_never_launches_a_task() {
        let run = async { panic!("a cancelled task must never launch") };
        let exit = supervise(run, CancellationToken::new(), None, async { Stop::Interrupt }).await;
        assert!(matches!(exit, Exit::Stopped(Stop::Interrupt, None)));
    }
}
