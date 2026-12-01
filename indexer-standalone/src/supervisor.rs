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

use std::time::Duration;
use tokio::task::JoinError;

/// The longest backoff before restarting a component.
const MAX_BACKOFF: Duration = Duration::from_secs(60);

/// What the supervisor does when a component fails.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Policy {
    /// An error ends the process.
    Fatal,
    /// An error restarts the component after a backoff.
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
        match result {
            Ok(Ok(())) => Outcome::Completed,
            // A component that joins a task of its own returns that task's panic as an error
            // (`.context("... panicked")`), which is still a panic.
            Ok(Err(error)) if is_child_panic(&error) => Outcome::Panicked,
            Ok(Err(error)) => Outcome::Failed(error),
            // A panic is never recovered from: an unwind does not reset storage-core's in-memory
            // state, so continuing would risk running on a bad state.
            Err(error) if error.is_panic() => Outcome::Panicked,
            Err(error) => Outcome::Failed(anyhow::Error::new(error).context("component cancelled")),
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
    /// Shut down: let the other components finish, then exit 0.
    Shutdown,
    /// Restart the component after the given delay.
    Restart(Duration),
    /// Do not run the component again; the others keep running.
    Stop,
}

/// Decide what to do with a component that ended with `outcome` on its `attempt`-th consecutive
/// restart, given whether shutdown has begun.
pub fn decide(policy: Policy, outcome: &Outcome, attempt: u32, shutting_down: bool) -> Decision {
    match (policy, outcome) {
        (_, Outcome::Panicked) => Decision::Exit(1),
        (Policy::Fatal, Outcome::Failed(_)) => Decision::Exit(1),
        (Policy::Fatal, Outcome::Completed) => Decision::Shutdown,
        (Policy::Restartable, Outcome::Failed(_)) if shutting_down => Decision::Stop,
        (Policy::Restartable, Outcome::Failed(_)) => Decision::Restart(backoff(attempt)),
        (Policy::Restartable, Outcome::Completed) => Decision::Stop,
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
    use crate::supervisor::{Decision, MAX_BACKOFF, Outcome, Policy, backoff, decide};
    use anyhow::anyhow;
    use std::time::Duration;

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

        let child = tokio::spawn(std::future::pending::<()>());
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
    fn fatal_completed_shuts_down() {
        for shutting_down in [false, true] {
            assert_eq!(
                decide(Policy::Fatal, &Outcome::Completed, 0, shutting_down),
                Decision::Shutdown
            );
        }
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
    fn restartable_completed_stops() {
        for shutting_down in [false, true] {
            assert_eq!(
                decide(Policy::Restartable, &Outcome::Completed, 0, shutting_down),
                Decision::Stop
            );
        }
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
}
