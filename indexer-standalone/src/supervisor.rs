// This file is part of midnight-indexer.
// Copyright (C) Midnight Foundation
// SPDX-License-Identifier: Apache-2.0
// Licensed under the Apache License, Version 2.0 (the "License");
// You may not use this file except in compliance with the License.
// You may obtain a copy of the License at
// http://www.apache.org/licenses/LICENSE-2.0
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

use anyhow::anyhow;
use indexer_common::telemetry::component;
use log::{error, info, warn};
use metrics::counter;
use std::{
    collections::HashMap,
    future::{Future, pending},
    pin::{Pin, pin},
    time::Duration,
};
use tokio::{
    select,
    sync::watch,
    task::{self, JoinError, JoinSet},
    time::{Instant, sleep, sleep_until},
};

/// The longest backoff before restarting a component.
const MAX_BACKOFF: Duration = Duration::from_secs(60);
/// How long shutdown waits for the components to finish before aborting what still runs.
pub const SHUTDOWN_GRACE: Duration = Duration::from_secs(60);
/// A run lasting longer than this resets the component's restart attempts.
const STABLE_RUN: Duration = Duration::from_secs(60);

pub type ComponentFuture = Pin<Box<dyn Future<Output = anyhow::Result<()>> + Send>>;

/// A supervised component: `factory` makes a fresh run of it, once at start and once per restart.
pub struct Component {
    pub name: &'static str,
    pub policy: Policy,
    pub factory: Box<dyn Fn() -> ComponentFuture>,
}

/// What the supervisor does when a component fails.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Policy {
    /// An error, or stopping before shutdown, ends the process.
    Fatal,
    /// An error, or stopping before shutdown, restarts the component after a backoff.
    Restartable,
}

/// How a component's run ended.
#[derive(Debug)]
pub enum Outcome {
    Completed,
    Failed(anyhow::Error),
    Panicked,
}

impl From<Result<anyhow::Result<()>, JoinError>> for Outcome {
    fn from(result: Result<anyhow::Result<()>, JoinError>) -> Self {
        use Outcome::*;
        match result {
            Ok(Ok(())) => Completed,
            // A component that joins a task of its own returns that task's panic as an error
            // (`.context("... panicked")`), which is still a panic.
            Ok(Err(error)) if is_child_panic(&error) => Panicked,
            Ok(Err(error)) => Failed(error),
            // A panic is never recovered from: an unwind does not reset storage-core's in-memory
            // state, so continuing would risk running on a bad state.
            Err(error) if error.is_panic() => Panicked,
            Err(error) => Failed(anyhow::Error::new(error).context("component cancelled")),
        }
    }
}

/// Whether `error` carries the panic of a task the component joined.
fn is_child_panic(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        cause
            .downcast_ref::<JoinError>()
            .is_some_and(JoinError::is_panic)
    })
}

/// What the supervisor does next.
#[derive(Debug, PartialEq, Eq)]
pub enum Decision {
    /// Exit the process with the given code.
    Exit(i32),
    /// Restart the component after the given delay.
    Restart(Duration),
    /// Do not run the component again; the others keep running.
    Stop,
}

/// Decide what to do with a component that ended with `outcome` on its `attempt`-th consecutive
/// restart, given whether shutdown has begun.
pub fn decide(policy: Policy, outcome: &Outcome, attempt: u32, shutting_down: bool) -> Decision {
    use {Decision::*, Outcome::*, Policy::*};
    // A component stops without an error only when told to shut down, so stopping before is unexpected.
    match (policy, outcome) {
        (_, Panicked) => Exit(1),
        (Fatal, Failed(_)) => Exit(1),
        (Fatal, Completed) if shutting_down => Stop,
        (Fatal, Completed) => Exit(1),
        (Restartable, Failed(_) | Completed) if shutting_down => Stop,
        (Restartable, Failed(_) | Completed) => Restart(backoff(attempt)),
    }
}

/// Run the components until the process must end: `Ok` for a shutdown after `shutdown_signal`,
/// `Err` for a panic or a fatal component failing or stopping before shutdown. Every
/// component handles SIGTERM itself; `shutdown_signal` only marks shutdown as begun, so that no
/// component is restarted from then on and the components still running at [SHUTDOWN_GRACE]
/// after it are aborted.
pub async fn supervise(
    components: Vec<Component>,
    shutdown_signal: impl Future<Output = ()>,
) -> anyhow::Result<()> {
    let (shutting_down, shutting_down_rx) = watch::channel(false);
    let mut runs = Runs::new(shutting_down_rx);
    let mut attempts = vec![0; components.len()];

    for (index, component) in components.iter().enumerate() {
        runs.start(index, component, Duration::ZERO);
    }

    let mut shutdown_signal = pin!(shutdown_signal);
    let mut deadline = None::<Instant>;

    loop {
        let grace = async {
            match deadline {
                Some(deadline) => sleep_until(deadline).await,
                None => pending().await,
            }
        };

        // Biased so that a SIGTERM is registered before a component's run ending on it is handled.
        select! {
            biased;

            _ = &mut shutdown_signal, if deadline.is_none() => {
                info!("received SIGTERM, shutting down");
                shutting_down.send_replace(true);
                deadline = Some(Instant::now() + SHUTDOWN_GRACE);
            }
            _ = grace => {
                for index in runs.indices() {
                    let name = components[index].name;
                    warn!(
                        component = name;
                        "still running at the end of the shutdown grace, aborting"
                    );
                }
                return Ok(());
            }
            joined = runs.join_next() => {
                let Some((index, started, result)) = joined else {
                    info!("all components finished");
                    return Ok(());
                };
                let component = &components[index];
                let name = component.name;

                let outcome = result.into();
                handle_exit(name, &outcome);
                if started.elapsed() > STABLE_RUN {
                    attempts[index] = 0;
                }

                use Decision::*;
                match decide(component.policy, &outcome, attempts[index], deadline.is_some()) {
                    Exit(code) => {
                        return Err(anyhow!("{name} ended the process with exit code {code}"));
                    }
                    Restart(backoff) => {
                        let attempt = attempts[index];
                        error!(component = name, attempt, backoff:?; "restarting component");
                        counter!("component_restarts_total", "component" => name).increment(1);
                        attempts[index] += 1;
                        runs.start(index, component, backoff);
                    }
                    Stop => info!(component = name; "component stopped"),
                }
            }
        }
    }
}

/// The components' runs in progress, each by the index of its component and when it started.
struct Runs {
    runs: JoinSet<anyhow::Result<()>>,
    running: HashMap<task::Id, (usize, Instant)>,
    shutting_down: watch::Receiver<bool>,
}

impl Runs {
    fn new(shutting_down: watch::Receiver<bool>) -> Self {
        Self {
            runs: JoinSet::new(),
            running: HashMap::new(),
            shutting_down,
        }
    }

    /// Start a run of the component after `delay`. A component waiting out its delay has no run
    /// to receive SIGTERM, so it completes instead of starting once shutdown has begun.
    fn start(&mut self, index: usize, component: &Component, delay: Duration) {
        let run = component::with(Some(component.name), (component.factory)());
        let mut shutting_down = self.shutting_down.clone();

        let handle = self.runs.spawn(async move {
            select! {
                _ = sleep(delay) => run.await,
                _ = shutdown_begun(&mut shutting_down) => Ok(()),
            }
        });

        self.running
            .insert(handle.id(), (index, Instant::now() + delay));
    }

    /// The next run to end, `None` if there are none left.
    async fn join_next(
        &mut self,
    ) -> Option<(usize, Instant, Result<anyhow::Result<()>, JoinError>)> {
        let (id, result) = match self.runs.join_next_with_id().await? {
            Ok((id, result)) => (id, Ok(result)),
            Err(error) => (error.id(), Err(error)),
        };
        let (index, started) = self.running.remove(&id).expect("every run is tracked");

        Some((index, started, result))
    }

    fn indices(&self) -> impl Iterator<Item = usize> {
        self.running.values().map(|(index, _)| *index)
    }
}

async fn shutdown_begun(shutting_down: &mut watch::Receiver<bool>) {
    // The returned `Ref` is dropped right away: it is not `Send`.
    let _ = shutting_down.wait_for(|shutting_down| *shutting_down).await;
}

fn handle_exit(task_name: &str, outcome: &Outcome) {
    use Outcome::*;
    match outcome {
        Failed(error) => {
            let backtrace = error.backtrace();
            let error = format!("{error:#}");
            error!(component = task_name, error, backtrace:%; "{task_name} exited with ERROR");
        }
        // The panic hook has logged the panic itself.
        Panicked => error!(component = task_name; "{task_name} panicked"),
        Completed => info!(component = task_name; "{task_name} terminated"),
    }
}

/// One second doubling per attempt, capped at [MAX_BACKOFF].
fn backoff(attempt: u32) -> Duration {
    1u64.checked_shl(attempt)
        .map(Duration::from_secs)
        .map_or(MAX_BACKOFF, |backoff| backoff.min(MAX_BACKOFF))
}

#[cfg(test)]
mod tests {
    use crate::supervisor::{
        Component, ComponentFuture, Decision, MAX_BACKOFF, Outcome, Policy, SHUTDOWN_GRACE,
        backoff, decide, supervise,
    };
    use anyhow::anyhow;
    use std::{
        future::pending,
        sync::{
            Arc,
            atomic::{AtomicU32, Ordering},
        },
        time::Duration,
    };
    use tokio::time::{Instant, sleep};

    /// A component's own task panicking and the component returning that as an error, as the API
    /// and the wallet-indexer do, is a panic, however deep the context; a cancelled child is not.
    #[tokio::test]
    async fn child_panic_returned_as_error_is_panicked() {
        use anyhow::Context;

        let panicked = tokio::spawn(async { panic!("child") }).await;
        let error = panicked
            .context("serve_api_task panicked")
            .context("run indexer-api")
            .unwrap_err();
        assert!(matches!(Outcome::from(Ok(Err(error))), Outcome::Panicked));

        let child = tokio::spawn(pending::<()>());
        child.abort();
        let error = child.await.context("child cancelled").unwrap_err();
        assert!(matches!(Outcome::from(Ok(Err(error))), Outcome::Failed(_)));
    }

    #[test]
    fn panicked_exits_1_for_every_policy() {
        for policy in [Policy::Fatal, Policy::Restartable] {
            for shutting_down in [false, true] {
                assert_eq!(
                    decide(policy, &Outcome::Panicked, 0, shutting_down),
                    Decision::Exit(1)
                );
            }
        }
    }

    #[test]
    fn fatal_failed_exits_1_even_when_shutting_down() {
        for shutting_down in [false, true] {
            assert_eq!(
                decide(
                    Policy::Fatal,
                    &Outcome::Failed(anyhow!("boom")),
                    0,
                    shutting_down
                ),
                Decision::Exit(1)
            );
        }
    }

    #[test]
    fn fatal_completed_stops_when_shutting_down_and_exits_1_otherwise() {
        assert_eq!(
            decide(Policy::Fatal, &Outcome::Completed, 0, true),
            Decision::Stop
        );
        assert_eq!(
            decide(Policy::Fatal, &Outcome::Completed, 0, false),
            Decision::Exit(1)
        );
    }

    #[test]
    fn restartable_failed_restarts_with_backoff() {
        assert_eq!(
            decide(
                Policy::Restartable,
                &Outcome::Failed(anyhow!("boom")),
                3,
                false
            ),
            Decision::Restart(Duration::from_secs(8))
        );
    }

    #[test]
    fn restartable_failed_stops_when_shutting_down() {
        assert_eq!(
            decide(
                Policy::Restartable,
                &Outcome::Failed(anyhow!("boom")),
                0,
                true
            ),
            Decision::Stop
        );
    }

    #[test]
    fn restartable_completed_stops_when_shutting_down_and_restarts_otherwise() {
        assert_eq!(
            decide(Policy::Restartable, &Outcome::Completed, 0, true),
            Decision::Stop
        );
        assert_eq!(
            decide(Policy::Restartable, &Outcome::Completed, 3, false),
            Decision::Restart(Duration::from_secs(8))
        );
    }

    #[test]
    fn backoff_doubles_from_one_second_and_caps() {
        assert_eq!(backoff(0), Duration::from_secs(1));
        assert_eq!(backoff(1), Duration::from_secs(2));
        assert_eq!(backoff(5), Duration::from_secs(32));
        assert_eq!(backoff(6), MAX_BACKOFF);
        assert_eq!(backoff(63), MAX_BACKOFF);
        assert_eq!(backoff(64), MAX_BACKOFF);
        assert_eq!(backoff(u32::MAX), MAX_BACKOFF);
    }

    #[tokio::test]
    async fn join_results_map_to_outcomes() {
        let completed = tokio::spawn(async { Ok(()) }).await;
        assert!(matches!(Outcome::from(completed), Outcome::Completed));

        let failed = tokio::spawn(async { Err(anyhow!("boom")) }).await;
        assert!(matches!(Outcome::from(failed), Outcome::Failed(_)));

        let panicked = tokio::spawn(async { panic!("boom") }).await;
        assert!(matches!(Outcome::from(panicked), Outcome::Panicked));

        let cancelled = tokio::spawn(std::future::pending::<anyhow::Result<()>>());
        cancelled.abort();
        assert!(matches!(Outcome::from(cancelled.await), Outcome::Failed(_)));
    }

    fn component(
        name: &'static str,
        policy: Policy,
        factory: impl Fn() -> ComponentFuture + 'static,
    ) -> Component {
        Component {
            name,
            policy,
            factory: Box::new(factory),
        }
    }

    #[tokio::test(start_paused = true)]
    async fn fatal_failure_ends_supervise_with_err() {
        let components = vec![
            component("fatal", Policy::Fatal, || {
                Box::pin(async { Err(anyhow!("boom")) })
            }),
            component("other", Policy::Restartable, || Box::pin(pending())),
        ];

        assert!(supervise(components, pending()).await.is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn panic_ends_supervise_with_err() {
        let components = vec![
            component("fatal", Policy::Fatal, || Box::pin(pending())),
            component("panicking", Policy::Restartable, || {
                Box::pin(async { panic!("boom") })
            }),
        ];

        assert!(supervise(components, pending()).await.is_err());
    }

    /// A failing restartable is restarted after backoffs of 1 s, 2 s and 4 s while the fatal
    /// component runs; the shutdown signal at 10 s ends the restartable's pending backoff instead
    /// of restarting it, and the fatal component completing on it at the same instant is a
    /// shutdown, not a failure.
    #[tokio::test(start_paused = true)]
    async fn restartable_failure_restarts_until_shutdown() {
        let runs = Arc::new(AtomicU32::new(0));
        let components = vec![
            component("fatal", Policy::Fatal, || {
                Box::pin(async {
                    sleep(Duration::from_secs(10)).await;
                    Ok(())
                })
            }),
            component("failing", Policy::Restartable, {
                let runs = runs.clone();
                move || {
                    let runs = runs.clone();
                    Box::pin(async move {
                        runs.fetch_add(1, Ordering::SeqCst);
                        Err(anyhow!("boom"))
                    })
                }
            }),
        ];

        let result = supervise(components, sleep(Duration::from_secs(10))).await;

        assert!(result.is_ok());
        // Runs at 0 s, 1 s, 3 s and 7 s; the run due at 15 s never starts.
        assert_eq!(runs.load(Ordering::SeqCst), 4);
    }

    /// A restartable stopping before shutdown is restarted like a failing one.
    #[tokio::test(start_paused = true)]
    async fn restartable_stopping_before_shutdown_restarts() {
        let runs = Arc::new(AtomicU32::new(0));
        let components = vec![
            component("fatal", Policy::Fatal, || Box::pin(pending())),
            component("completing", Policy::Restartable, {
                let runs = runs.clone();
                move || {
                    let runs = runs.clone();
                    Box::pin(async move {
                        runs.fetch_add(1, Ordering::SeqCst);
                        Ok(())
                    })
                }
            }),
        ];

        let result = supervise(components, sleep(Duration::from_secs(10))).await;

        assert!(result.is_ok());
        // Runs at 0 s, 1 s, 3 s and 7 s; the run due at 15 s never starts.
        assert_eq!(runs.load(Ordering::SeqCst), 4);
    }

    /// A fatal component stopping before shutdown ends supervise with `Err`.
    #[tokio::test(start_paused = true)]
    async fn fatal_stopping_before_shutdown_ends_supervise_with_err() {
        let components = vec![
            component("fatal", Policy::Fatal, || Box::pin(async { Ok(()) })),
            component("other", Policy::Restartable, || Box::pin(pending())),
        ];

        assert!(supervise(components, pending()).await.is_err());
    }

    /// After the shutdown signal, a component that does not finish is aborted once the grace
    /// period has passed, and supervise still ends with `Ok`.
    #[tokio::test(start_paused = true)]
    async fn straggler_is_aborted_after_the_shutdown_grace() {
        let started = Instant::now();
        let components = vec![component("straggler", Policy::Restartable, || {
            Box::pin(pending())
        })];

        let result = supervise(components, sleep(Duration::from_secs(1))).await;

        assert!(result.is_ok());
        assert_eq!(started.elapsed(), Duration::from_secs(1) + SHUTDOWN_GRACE);
    }

    /// Components completing on SIGTERM end supervise with `Ok` without waiting for the grace.
    #[tokio::test(start_paused = true)]
    async fn components_completing_on_shutdown_end_supervise_with_ok() {
        let started = Instant::now();
        let components = vec![
            component("fatal", Policy::Fatal, || {
                Box::pin(async {
                    sleep(Duration::from_secs(2)).await;
                    Ok(())
                })
            }),
            component("restartable", Policy::Restartable, || {
                Box::pin(async {
                    sleep(Duration::from_secs(2)).await;
                    Ok(())
                })
            }),
        ];

        let result = supervise(components, sleep(Duration::from_secs(1))).await;

        assert!(result.is_ok());
        assert_eq!(started.elapsed(), Duration::from_secs(2));
    }
}
