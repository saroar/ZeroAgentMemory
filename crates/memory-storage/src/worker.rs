//! One dedicated thread that owns a blocking resource.
//!
//! Callers hand over closures through a bounded queue and await a
//! runtime-independent reply. The calling thread never blocks: a full queue is
//! refused at once.

use std::future::Future;
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::thread;

use futures_channel::oneshot;

use crate::StorageError;

type Job<S> = Box<dyn FnOnce(&mut S) + Send>;

/// Handle to the thread owning an `S`. Dropping it lets queued work finish and
/// then ends the thread without waiting for it.
pub(crate) struct Worker<S> {
    jobs: SyncSender<Job<S>>,
    finished: oneshot::Receiver<()>,
}

impl<S: 'static> Worker<S> {
    /// Starts the thread and builds `S` on it, so slow setup stays off the
    /// caller. `S` itself never crosses threads.
    pub(crate) async fn start<F>(capacity: usize, build: F) -> Result<Self, StorageError>
    where
        F: FnOnce() -> Result<S, StorageError> + Send + 'static,
    {
        let (jobs, queue) = sync_channel::<Job<S>>(capacity.max(1));
        let (ready_tx, ready_rx) = oneshot::channel();
        let (finished_tx, finished) = oneshot::channel();
        thread::Builder::new()
            .name("memory-storage".into())
            .spawn(move || {
                match build() {
                    Ok(state) => {
                        // A caller that gave up on opening gets no worker.
                        if ready_tx.send(Ok(())).is_ok() {
                            run(state, &queue);
                        }
                    }
                    Err(error) => {
                        let _ = ready_tx.send(Err(error));
                    }
                }
                let _ = finished_tx.send(());
            })
            .map_err(|_| StorageError::Io)?;
        ready_rx.await.map_err(|_| StorageError::Closed)??;
        Ok(Self { jobs, finished })
    }

    /// Queues `job` when first polled. Dropping the future afterwards does not
    /// cancel the job, so a write may still commit.
    pub(crate) fn submit<T, F>(
        &self,
        job: F,
    ) -> impl Future<Output = Result<T, StorageError>> + Send + use<T, F, S>
    where
        T: Send + 'static,
        F: FnOnce(&mut S) -> Result<T, StorageError> + Send + 'static,
    {
        let jobs = self.jobs.clone();
        async move {
            let (reply, answer) = oneshot::channel();
            let job: Job<S> = Box::new(move |state| {
                let _ = reply.send(job(state));
            });
            let admitted = jobs.try_send(job).map_err(|error| match error {
                TrySendError::Full(_) => StorageError::Overloaded,
                TrySendError::Disconnected(_) => StorageError::Closed,
            });
            // Release the queue before waiting so shutdown is not held up.
            drop(jobs);
            admitted?;
            // The job was accepted but its thread died before answering.
            answer.await.map_err(|_| StorageError::OutcomeUnknown)?
        }
    }

    /// Finishes queued work, drops `S` and waits for the thread to be done.
    pub(crate) async fn close(self) {
        drop(self.jobs);
        let _ = self.finished.await;
    }
}

fn run<S>(mut state: S, queue: &Receiver<Job<S>>) {
    while let Ok(job) = queue.recv() {
        job(&mut state);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    fn block_on<F: Future>(future: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(future)
    }

    #[test]
    fn a_full_queue_is_refused_without_blocking() {
        block_on(async {
            let worker = Worker::start(1, || Ok(0_u32)).await.unwrap();
            let (started_tx, started_rx) = channel::<()>();
            let (release_tx, release_rx) = channel::<()>();
            let running = tokio::spawn(worker.submit(move |count: &mut u32| {
                started_tx.send(()).unwrap();
                release_rx.recv().unwrap();
                *count += 1;
                Ok(*count)
            }));
            tokio::task::yield_now().await;
            started_rx.recv().unwrap();
            let queued = tokio::spawn(worker.submit(|count: &mut u32| {
                *count += 1;
                Ok(*count)
            }));
            tokio::task::yield_now().await;
            let refused = worker.submit(|count: &mut u32| Ok(*count)).await;
            assert_eq!(refused, Err(StorageError::Overloaded));
            release_tx.send(()).unwrap();
            assert_eq!(running.await.unwrap(), Ok(1));
            assert_eq!(queued.await.unwrap(), Ok(2));
            worker.close().await;
        });
    }

    #[test]
    fn setup_failure_is_reported() {
        let result = block_on(Worker::<()>::start(1, || Err(StorageError::UnsafePath)));
        assert_eq!(result.err(), Some(StorageError::UnsafePath));
    }

    #[test]
    fn a_dead_worker_reports_an_unknown_outcome_then_closed() {
        block_on(async {
            let worker = Worker::start(1, || Ok(())).await.unwrap();
            let lost: Result<(), _> = worker
                .submit(|_| std::panic::resume_unwind(Box::new(())))
                .await;
            assert_eq!(lost, Err(StorageError::OutcomeUnknown));
            // The queue disconnects once the thread has unwound.
            while worker.submit(|_| Ok(())).await != Err(StorageError::Closed) {
                std::thread::yield_now();
            }
        });
    }
}
