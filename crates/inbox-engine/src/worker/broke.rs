//! A job that a fault ends (a panic: a mail nobody thought of, met by a line that thought it impossible) ends
//! only itself. It gives an error like any other, so all that a failed job does follows: its account is free
//! again, the change or the mail goes back into its row, the next try waits longer each time, and whoever
//! asked hears of it. Everything else goes on.
use std::future::Future;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::pin::Pin;
use std::task::{Context, Poll};

use super::*;

/// What a job that broke says: something couldn't be read. (The panic itself is in the crash report.)
pub(super) fn broke() -> Fault {
    Fault::Provider(s::ProviderFailure::local(s::FailureKind::InvalidResponse, "jobBroke"))
}

/// A job's work; when it breaks, `broke` as its error. `kind` names it in the log.
pub(super) async fn caught<T>(kind: &'static str, work: impl Future<Output = Result<T>>) -> Result<T> {
    caught_or(kind, work, || Err(broke())).await
}

/// A job's work; when it breaks, `instead`.
pub(super) async fn caught_or<T>(kind: &'static str, work: impl Future<Output = T>, instead: impl FnOnce() -> T) -> T {
    let work = async {
        breaks_for_a_test(kind);
        work.await
    };
    match (Caught { work: Box::pin(work) }).await {
        Some(done) => done,
        None => {
            crate::log::note("a job broke", kind);
            instead()
        }
    }
}

/// None once its work has panicked.
struct Caught<F> {
    work: Pin<Box<F>>,
}
impl<F: Future> Future for Caught<F> {
    type Output = Option<F::Output>;
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        // (It is never polled again after a panic: what it held is only dropped.)
        match catch_unwind(AssertUnwindSafe(|| self.work.as_mut().poll(cx))) {
            Ok(Poll::Pending) => Poll::Pending,
            Ok(Poll::Ready(done)) => Poll::Ready(Some(done)),
            Err(_) => Poll::Ready(None),
        }
    }
}

/// A test build's jobs break as the file named by INBOX_TEST_JOBS_BREAK says, a kind and how often a line
/// ("round 2").
fn breaks_for_a_test(kind: &str) {
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let Some(file) = inbox_source::lab_var_os!("INBOX_TEST_JOBS_BREAK") else { return };
    let turn = ONE.lock().unwrap_or_else(|p| p.into_inner());
    let said = std::fs::read_to_string(&file).unwrap_or_default();
    let mut hit = false;
    let left: Vec<String> = said
        .lines()
        .map(|line| match line.rsplit_once(' ').and_then(|(k, n)| Some((k, n.trim().parse::<u32>().ok()?))) {
            Some((k, n)) if k == kind && n > 0 && !hit => {
                hit = true;
                format!("{k} {}", n - 1)
            }
            _ => line.to_owned(),
        })
        .collect();
    if hit {
        let _written = std::fs::write(&file, left.join("\n"));
        drop(turn);
        panic!("the job breaks, as a test asked");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_job_that_breaks_gives_an_error_of_its_own() {
        // At once, and after it had waited for something.
        for waits in [false, true] {
            let work = async {
                if waits {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                let nothing: Option<u8> = None;
                Ok(nothing.expect("as the test asks"))
            };
            assert_eq!(caught("test", work).await, Err(broke()));
        }
        assert_eq!(caught("test", async { Ok(7) }).await, Ok(7));
        assert_eq!(caught("test", async { Err::<u8, _>(Fault::Offline) }).await, Err(Fault::Offline));
        assert_eq!(caught_or("test", async { panic!("as the test asks") }, || 3).await, 3);
    }

    /// The account isn't signed out for it, nor is it taken for a server that can't be reached.
    #[test]
    fn what_it_says_blames_no_sign_in_and_no_network() {
        let f = broke();
        assert!(!f.unavailable() && !matches!(f, Fault::AuthRequired | Fault::Stale | Fault::Storage));
    }
}
