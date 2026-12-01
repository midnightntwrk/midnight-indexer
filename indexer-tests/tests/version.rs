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

#![cfg(feature = "standalone")]

use std::{env, process::Command, sync::LazyLock};

static WS_DIR: LazyLock<String> = LazyLock::new(|| format!("{}/..", env!("CARGO_MANIFEST_DIR")));
static TARGET_DIR: LazyLock<String> = LazyLock::new(|| {
    env::var("CARGO_TARGET_DIR").unwrap_or_else(|_| format!("{}/target", *WS_DIR))
});

/// `--version` must work without a config file and report the workspace version. The binary is
/// built by `just test` before the tests run.
#[test]
fn prints_version_without_config() {
    let bin = format!("{}/debug/indexer-standalone", *TARGET_DIR);
    for flag in ["--version", "-v"] {
        let output = Command::new(&bin)
            .arg(flag)
            .env_remove("CONFIG_FILE")
            .output()
            .expect("spawn indexer-standalone");

        assert!(
            output.status.success(),
            "exit status was {:?} for {flag}: stderr={}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );

        let stdout = String::from_utf8(output.stdout).expect("stdout utf-8");
        let first_line = stdout.lines().next().unwrap_or_default();
        assert!(
            first_line.starts_with(&format!("indexer-standalone {}", env!("CARGO_PKG_VERSION"))),
            "unexpected output for {flag}: {first_line:?}"
        );
    }
}
