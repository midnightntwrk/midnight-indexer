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

//! Limits checked on GraphQL documents before they are parsed.

use async_graphql::{
    ServerError, ServerResult, Variables,
    extensions::{Extension, ExtensionContext, ExtensionFactory, NextParseQuery},
    parser::types::ExecutableDocument,
};
use std::sync::{Arc, LazyLock};

/// Maximum combined nesting of `{` and `[` in a GraphQL document, checked before parsing.
///
/// This counts selection sets, list values, object values and list types alike, on the raw
/// document. It is not the schema's `max_depth`, which counts selection sets only, is checked
/// after parsing, and is 15 by default. Client documents nest far less deeply than this limit.
pub(in crate::infra::api) const MAX_DOCUMENT_DEPTH: usize = 64;

/// Rejects documents nested deeper than [`MAX_DOCUMENT_DEPTH`] before they are parsed.
///
/// Extensions run in registration order, so this must be registered before any other extension
/// that parses the document.
pub(super) struct DocumentLimits;

impl ExtensionFactory for DocumentLimits {
    fn create(&self) -> Arc<dyn Extension> {
        // The extension has no state, so every request shares one instance.
        static EXTENSION: LazyLock<Arc<DocumentLimitsExtension>> =
            LazyLock::new(|| Arc::new(DocumentLimitsExtension));
        EXTENSION.clone()
    }
}

struct DocumentLimitsExtension;

#[async_graphql::async_trait::async_trait]
impl Extension for DocumentLimitsExtension {
    async fn parse_query(
        &self,
        ctx: &ExtensionContext<'_>,
        query: &str,
        variables: &Variables,
        next: NextParseQuery<'_>,
    ) -> ServerResult<ExecutableDocument> {
        if depth(query, MAX_DOCUMENT_DEPTH).is_none() {
            return Err(ServerError::new(
                format!("document depth exceeds the limit of {MAX_DOCUMENT_DEPTH}"),
                None,
            ));
        }

        next.run(ctx, query, variables).await
    }
}

/// Lexical state of [`depth`].
#[derive(Clone, Copy)]
enum State {
    /// `start` is the depth at the opening `"""`, `opened` the number of `{` and `[` since.
    BlockString {
        opened: usize,
        start: usize,
    },
    Code,
    Comment,
    String,
}

/// The maximum combined nesting of `{` and `[` in `document` outside strings, block strings and
/// comments, or `None` if it exceeds `limit`. The scan stops as soon as it does.
///
/// It follows the lexical rules of the GraphQL grammar: a string ends at its closing quote or at
/// a line terminator, `\` escapes the next character in a string and `\"""` is an escaped quote
/// in a block string, and a comment runs to the end of its line. Every delimiter is ASCII and
/// UTF-8 continuation bytes are at least 0x80, so walking bytes is UTF-8 safe.
///
/// The grammar reads an unterminated `"""` as the empty string `""` followed by a string, and
/// whatever follows that as code. So inside a block string every `{` and `[` is counted on top
/// of the depth at its start, and if the document ends before the block string does, that upper
/// bound is the result.
fn depth(document: &str, limit: usize) -> Option<usize> {
    use State::*;

    let bytes = document.as_bytes();
    let mut state = Code;
    let mut depth = 0usize;
    let mut max = 0usize;
    let mut index = 0;

    while let Some(&byte) = bytes.get(index) {
        let rest = &bytes[index..];

        index += match state {
            Code => match byte {
                b'#' => {
                    state = Comment;
                    1
                }
                // Checked before `"`, which also matches its first byte.
                b'"' if rest.starts_with(br#"""""#) => {
                    state = BlockString {
                        opened: 0,
                        start: depth,
                    };
                    3
                }
                b'"' => {
                    state = String;
                    1
                }
                b'{' | b'[' => {
                    depth += 1;
                    if depth > limit {
                        return None;
                    }
                    max = max.max(depth);
                    1
                }
                // Closers without an opener never take the depth below zero.
                b'}' | b']' => {
                    depth = depth.saturating_sub(1);
                    1
                }
                _ => 1,
            },
            String => match byte {
                // A line terminator cannot be escaped; it ends the string below.
                b'\\' if !matches!(rest.get(1), Some(b'\n' | b'\r')) => 2,
                b'"' | b'\n' | b'\r' => {
                    state = Code;
                    1
                }
                _ => 1,
            },
            BlockString { opened, start } => {
                if rest.starts_with(br#"\""""#) {
                    4
                } else if rest.starts_with(br#"""""#) {
                    state = Code;
                    3
                } else {
                    if matches!(byte, b'{' | b'[') {
                        state = BlockString {
                            opened: opened + 1,
                            start,
                        };
                    }
                    1
                }
            }
            Comment => {
                if matches!(byte, b'\n' | b'\r') {
                    state = Code;
                }
                1
            }
        };
    }

    let max = match state {
        // Unterminated: its brackets count as code.
        BlockString { opened, start } => max.max(start.saturating_add(opened)),
        _ => max,
    };
    (max <= limit).then_some(max)
}

#[cfg(test)]
pub(in crate::infra::api) mod tests {
    use crate::{
        domain::storage::NoopStorage,
        infra::api::v4::{
            extensions::{MAX_DOCUMENT_DEPTH, depth},
            schema_builder,
        },
    };
    use indexer_common::domain::NoopSubscriber;

    /// The error for a document nested beyond the limit.
    pub(in crate::infra::api) fn depth_error() -> String {
        format!("document depth exceeds the limit of {MAX_DOCUMENT_DEPTH}")
    }

    /// `query { a { a { … } } }` with `n` nested selection sets.
    pub(in crate::infra::api) fn nested_selection(n: usize) -> String {
        format!("query {}{}", "{ a ".repeat(n), "}".repeat(n))
    }

    /// `query { __typename(x: [[…1…]]) }` nested `n` deep, counting the selection set.
    ///
    /// `__typename` ignores its arguments, so the document executes when it is within the limit.
    pub(in crate::infra::api) fn nested_list(n: usize) -> String {
        format!(
            "query {{ __typename(x: {}1{}) }}",
            "[".repeat(n - 1),
            "]".repeat(n - 1)
        )
    }

    /// Asserts that a document of depth `MAX_DOCUMENT_DEPTH` passes and one level more does not.
    fn assert_limit(document: impl Fn(usize) -> String) {
        assert_eq!(
            depth(&document(MAX_DOCUMENT_DEPTH), MAX_DOCUMENT_DEPTH),
            Some(MAX_DOCUMENT_DEPTH)
        );
        assert_eq!(
            depth(&document(MAX_DOCUMENT_DEPTH + 1), MAX_DOCUMENT_DEPTH),
            None
        );
    }

    #[test]
    fn depth_counts_selection_sets() {
        assert_limit(nested_selection);
    }

    #[test]
    fn depth_counts_list_values() {
        assert_limit(nested_list);
    }

    #[test]
    fn depth_counts_mixed_brackets() {
        assert_limit(|n| {
            let (open, close) = (0..n - 1)
                .map(|level| {
                    if level % 2 == 0 {
                        ("[", "]")
                    } else {
                        ("{a: ", "}")
                    }
                })
                .fold((String::new(), String::new()), |(open, close), (o, c)| {
                    (open + o, c.to_owned() + &close)
                });
            format!("query {{ f(x: {open}1{close}) }}")
        });
    }

    #[test]
    fn unbalanced_closers_do_not_lower_the_depth() {
        let closers = "}]".repeat(100);
        assert_eq!(
            depth(&format!("{closers}query {{ a }}"), MAX_DOCUMENT_DEPTH),
            Some(1)
        );

        let document = format!("{closers}{}", nested_selection(MAX_DOCUMENT_DEPTH + 1));
        assert_eq!(depth(&document, MAX_DOCUMENT_DEPTH), None);
    }

    #[test]
    fn depth_ignores_brackets_in_strings() {
        let brackets = "{[".repeat(100);
        let document = format!(r#"query {{ f(x: "{brackets}\"{brackets}\\") }}"#);
        assert_eq!(depth(&document, MAX_DOCUMENT_DEPTH), Some(1));
    }

    #[test]
    fn depth_ignores_brackets_in_block_strings() {
        let brackets = "{[".repeat(100);
        let document =
            format!("query {{ f(x: \"\"\"{brackets}\\\"\"\"{brackets}\n\"{brackets}\"\"\") }}");
        assert_eq!(depth(&document, MAX_DOCUMENT_DEPTH), Some(1));
    }

    #[test]
    fn depth_ignores_brackets_in_comments() {
        let brackets = "{[".repeat(100);
        for end in ["\n", "\r", "\r\n"] {
            let document = format!("# {brackets}{end}query {{ a # {brackets}{end}}}");
            assert_eq!(
                depth(&document, MAX_DOCUMENT_DEPTH),
                Some(1),
                "end: {end:?}"
            );
        }
    }

    #[test]
    fn line_terminator_ends_an_unterminated_string() {
        for end in ["\n", "\r", "\\\n"] {
            let document = format!(
                "query {{ f(x: \"open{end}{}1{}) }}",
                "[".repeat(MAX_DOCUMENT_DEPTH),
                "]".repeat(MAX_DOCUMENT_DEPTH)
            );
            assert_eq!(depth(&document, MAX_DOCUMENT_DEPTH), None, "end: {end:?}");
        }
    }

    #[test]
    fn unterminated_block_string_counts_every_bracket() {
        // The grammar reads `""" x"` as `""` followed by `" x"`, and the lists after it as code.
        for quote in [r#"""" x" "#, r#"""" "#] {
            let document = format!(
                "query {{ f(x: [{quote}{}1{}]) }}",
                "[".repeat(MAX_DOCUMENT_DEPTH - 1),
                "]".repeat(MAX_DOCUMENT_DEPTH - 1)
            );
            assert_eq!(depth(&document, MAX_DOCUMENT_DEPTH), None, "quote: {quote}");
        }

        // An upper bound beyond the limit counts as beyond it.
        let document = format!(r#"query {{ f(x: """{}) }}"#, "[".repeat(1000));
        assert_eq!(depth(&document, MAX_DOCUMENT_DEPTH), None);
    }

    #[test]
    fn depth_handles_multibyte_utf8() {
        let document = "# ünïcödé {[\nquery { ñame(x: \"€😀{[\", y: \"\"\"日本{[\"\"\") { a } }";
        assert_eq!(depth(document, MAX_DOCUMENT_DEPTH), Some(2));
    }

    #[test]
    fn client_documents_stay_shallow() {
        let document = include_str!("../../../../../indexer-tests/e2e.graphql");
        let depth = depth(document, usize::MAX).expect("no document exceeds usize::MAX");
        assert!(depth <= 8, "depth: {depth}");
    }

    #[tokio::test]
    async fn schema_rejects_documents_nested_beyond_the_limit() {
        let schema = schema_builder::<NoopStorage, NoopStorage, NoopSubscriber>().finish();
        let errors = |response: &async_graphql::Response| {
            response
                .errors
                .iter()
                .map(|error| error.message.clone())
                .collect::<Vec<_>>()
        };

        let rejected = errors(&schema.execute(nested_list(MAX_DOCUMENT_DEPTH + 1)).await);
        assert_eq!(rejected, [depth_error()]);

        let accepted = schema.execute(nested_list(MAX_DOCUMENT_DEPTH)).await;
        assert_eq!(errors(&accepted), Vec::<String>::new());
        assert_eq!(
            accepted.data.into_json().expect("data is JSON"),
            serde_json::json!({ "__typename": "Query" })
        );
    }
}
