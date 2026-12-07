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

//! The component a task runs for, added to its log records as `component`; those logged by another
//! crate's code also get their target prefixed by the component's crate, e.g.
//! `chain_indexer::indexer_common::infra::pool::sqlite`.
//!
//! The tag is task-local: a task spawned with [tokio::spawn] or code run on another thread does not
//! inherit it, so spawn with [spawn] and run such code with [with_blocking] to carry it over.

use logforth::{
    Append, Diagnostic, Error,
    kv::{Key, Value, ValueView},
    record::Record,
};
use std::future::Future;
use tokio::task::JoinHandle;

tokio::task_local! {
    static COMPONENT: &'static str;
}

/// The component the current task runs for, if any.
pub fn current() -> Option<&'static str> {
    COMPONENT.try_with(|component| *component).ok()
}

/// Run the given future for the given component, or untagged for `None`.
pub async fn with<F: Future>(component: Option<&'static str>, future: F) -> F::Output {
    match component {
        Some(component) => COMPONENT.scope(component, future).await,
        None => future.await,
    }
}

/// Call the given function for the given component, or untagged for `None`.
pub fn with_blocking<T>(component: Option<&'static str>, f: impl FnOnce() -> T) -> T {
    match component {
        Some(component) => COMPONENT.sync_scope(component, f),
        None => f(),
    }
}

/// Spawn the given future as a task running for the current task's component.
pub fn spawn<F: Future<Output: Send + 'static> + Send + 'static>(
    future: F,
) -> JoinHandle<F::Output> {
    tokio::spawn(with(current(), future))
}

/// An appender writing log records through the given one, those of a component with its name as
/// `component` and, if logged by another crate's code, with their target prefixed by the
/// component's crate: `chain_indexer::indexer_common::infra::pool::sqlite`, shared code run by the
/// chain-indexer. A record already carrying `component` keeps it.
#[derive(Debug)]
pub(super) struct ComponentAppend<A>(pub(super) A);

impl<A: Append> Append for ComponentAppend<A> {
    fn append(&self, record: &Record, diags: &[Box<dyn Diagnostic>]) -> Result<(), Error> {
        let Some(component) = current() else {
            return self.0.append(record, diags);
        };

        let tagged = record.key_values().get("component").is_some();
        let target = (!in_crate(record.target(), component))
            .then(|| prefixed_target(component, record.target()));
        if tagged && target.is_none() {
            return self.0.append(record, diags);
        }

        // The key-values are borrowed from the record; a key is lent only as long as its view, so
        // the views are kept too.
        let views;
        let kvs;
        let mut builder = record.to_builder();
        if !tagged {
            views = record.key_values().iter().collect::<Vec<_>>();
            kvs = views
                .iter()
                .map(|(key, value)| (Key::borrowed(key.as_str()), borrowed(value)))
                .chain([(Key::new("component"), Value::static_str(component))])
                .collect::<Vec<_>>();
            builder = builder.key_values(kvs.as_slice());
        }
        if let Some(target) = &target {
            builder = builder.target(target);
        }

        self.0.append(&builder.build(), diags)
    }

    fn flush(&self) -> Result<(), Error> {
        self.0.flush()
    }
}

/// Whether the given target is in the crate of the given component, whose name is the crate's with
/// `-` for `_`.
fn in_crate(target: &str, component: &str) -> bool {
    let crate_name = target.split("::").next().unwrap_or_default();
    crate_name.len() == component.len()
        && crate_name
            .bytes()
            .zip(component.bytes())
            .all(|(t, c)| t == c || (t == b'_' && c == b'-'))
}

/// The given target prefixed by the crate of the given component, in one allocation.
fn prefixed_target(component: &str, target: &str) -> String {
    let mut prefixed = String::with_capacity(component.len() + 2 + target.len());
    prefixed.extend(component.chars().map(|c| if c == '-' { '_' } else { c }));
    prefixed.push_str("::");
    prefixed.push_str(target);
    prefixed
}

/// The given value, borrowed. Lists, maps and lazily formatted values, which records from `log`
/// never carry, are borrowed as displayed.
fn borrowed<'a>(value: &'a ValueView<'_>) -> Value<'a> {
    use ValueView::*;
    match value {
        None => Value::none(),
        BorrowedStr(s) => Value::str(s),
        StaticStr(s) => Value::static_str(s),
        Bytes(b) => Value::bytes(b),
        Bool(b) => Value::bool(*b),
        I64(i) => Value::i64(*i),
        U64(u) => Value::u64(*u),
        F64(f) => Value::f64(*f),
        I128(i) => Value::i128(*i),
        U128(u) => Value::u128(*u),
        Char(c) => Value::char(*c),
        value => Value::display(value),
    }
}

#[cfg(test)]
mod tests {
    use crate::telemetry::component::{ComponentAppend, current, spawn, with, with_blocking};
    use logforth::{
        Append, Diagnostic, Error,
        kv::{Key, Value},
        record::Record,
    };
    use parking_lot::Mutex;
    use std::sync::Arc;

    /// The target and key-values of an appended record.
    type Appended = (String, Vec<(String, String)>);

    /// Appends the target and key-values of each record.
    #[derive(Debug, Default)]
    struct Capture(Arc<Mutex<Vec<Appended>>>);

    impl Append for Capture {
        fn append(&self, record: &Record, _: &[Box<dyn Diagnostic>]) -> Result<(), Error> {
            let kvs = record
                .key_values()
                .iter()
                .map(|(key, value)| (key.as_str().to_owned(), value.to_string()))
                .collect();
            self.0.lock().push((record.target().to_owned(), kvs));
            Ok(())
        }

        fn flush(&self) -> Result<(), Error> {
            Ok(())
        }
    }

    fn append(
        component: Option<&'static str>,
        target: &str,
        kvs: &[(&'static str, &str)],
    ) -> Appended {
        let capture = Capture::default();
        let appended = capture.0.clone();
        let kvs = kvs
            .iter()
            .map(|(key, value)| (Key::new(key), Value::str(value)))
            .collect::<Vec<_>>();
        let record = Record::builder()
            .target(target)
            .key_values(kvs.as_slice())
            .build();
        with_blocking(component, || ComponentAppend(capture).append(&record, &[])).unwrap();
        appended.lock().pop().unwrap()
    }

    fn kvs(kvs: &[(&str, &str)]) -> Vec<(String, String)> {
        kvs.iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect()
    }

    #[test]
    fn component_records_are_tagged_and_other_crates_targets_prefixed() {
        let cases = [
            // Untagged.
            (
                None,
                "indexer_common::infra::pool::sqlite",
                &[("attempt", "1")][..],
                "indexer_common::infra::pool::sqlite",
                &[("attempt", "1")][..],
            ),
            // Another crate's code, run by a component.
            (
                Some("chain-indexer"),
                "indexer_common::infra::pool::sqlite",
                &[("attempt", "1")],
                "chain_indexer::indexer_common::infra::pool::sqlite",
                &[("attempt", "1"), ("component", "chain-indexer")],
            ),
            // The component's own code.
            (
                Some("chain-indexer"),
                "chain_indexer::pipeline::sourcing",
                &[],
                "chain_indexer::pipeline::sourcing",
                &[("component", "chain-indexer")],
            ),
            // Already carrying `component`, from the component's own code.
            (
                Some("wallet-indexer"),
                "wallet_indexer::application",
                &[("component", "wallet-indexer")],
                "wallet_indexer::application",
                &[("component", "wallet-indexer")],
            ),
            // Already carrying `component`, from another crate's code.
            (
                Some("wallet-indexer"),
                "midnight_indexer::supervisor",
                &[("component", "wallet-indexer")],
                "wallet_indexer::midnight_indexer::supervisor",
                &[("component", "wallet-indexer")],
            ),
            // Only the crate itself, not one whose name merely starts the same.
            (
                Some("indexer-api"),
                "indexer_api_ext",
                &[],
                "indexer_api::indexer_api_ext",
                &[("component", "indexer-api")],
            ),
        ];

        for (component, target, logged, expected_target, expected_kvs) in cases {
            assert_eq!(
                append(component, target, logged),
                (expected_target.to_owned(), kvs(expected_kvs)),
                "{target} logged for {component:?}"
            );
        }
    }

    #[tokio::test]
    async fn spawned_tasks_and_blocking_jobs_inherit_the_component() {
        assert_eq!(current(), None);

        let (task, job) = with(Some("wallet-indexer"), async {
            let task = spawn(async { current() });
            let component = current();
            let job = std::thread::spawn(move || with_blocking(component, current));
            (task.await.unwrap(), job.join().unwrap())
        })
        .await;
        assert_eq!(task, Some("wallet-indexer"));
        assert_eq!(job, Some("wallet-indexer"));

        assert_eq!(tokio::spawn(async { current() }).await.unwrap(), None);
        assert_eq!(spawn(async { current() }).await.unwrap(), None);
    }
}
