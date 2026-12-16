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

//! Container commands and fixtures.

use anyhow::{Context, ensure};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::{
    env, fs,
    path::Path,
    process::{Command, Output},
};

/// Runs a container command and decodes standard output as text.
///
/// # Errors
///
/// Returns an error if the container command fails.
pub fn command(arguments: &[&str]) -> anyhow::Result<String> {
    let output = command_output(arguments)?;
    Ok(String::from_utf8(output)
        .unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned()))
}

/// Returns the raw standard output of a container command.
///
/// Set `CONTAINER_ENGINE` to select a Docker-compatible CLI executable.
///
/// # Errors
///
/// Returns an error if the container command fails.
pub fn command_output(arguments: &[&str]) -> anyhow::Result<Vec<u8>> {
    let output = execute_command(arguments)?;
    ensure!(
        output.status.success(),
        "container command {} failed: {}",
        arguments.join(" "),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(output.stdout)
}

/// Collects a container's standard output and error logs.
///
/// # Errors
///
/// Returns an error if the container engine cannot be invoked.
pub fn logs(container: &str) -> anyhow::Result<String> {
    let output = execute_command(&["logs", container])?;
    Ok(format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    ))
}

/// Returns the host port published on IPv4 loopback for a container port and protocol.
///
/// # Errors
///
/// Returns an error if the engine cannot report a single loopback mapping.
pub fn port(container: &str, port: &str) -> anyhow::Result<u16> {
    let mapping = command(&["port", container, port])?;
    mapping
        .trim()
        .strip_prefix("127.0.0.1:")
        .and_then(|port| port.parse().ok())
        .with_context(|| {
            format!("expected a loopback mapping for {container} {port}, got {mapping:?}")
        })
}

/// Writes a fixture with a file mode readable by the container user after copying.
///
/// # Errors
///
/// Returns an error if the file cannot be written or its permissions cannot be set.
pub fn write_input(path: &Path, contents: impl AsRef<[u8]>) -> anyhow::Result<()> {
    fs::write(path, contents).with_context(|| format!("write {}", path.display()))?;
    set_permissions(path)
}

/// Copies a fixture into a container's filesystem.
///
/// # Errors
///
/// Returns an error if the source path is not UTF-8 or the copy fails.
pub fn copy_input(container: &str, source: &Path, destination: &str) -> anyhow::Result<()> {
    let source = source
        .to_str()
        .context("container input path is not UTF-8")?;
    command(&["cp", source, &format!("{container}:{destination}")])?;
    Ok(())
}

/// Runs a disposable container and returns its standard output.
///
/// Each transfer lists its source and destination. The helper copies input before startup and
/// output before cleanup.
///
/// # Errors
///
/// Returns an error if a container command fails, a host path is not UTF-8, or output permissions cannot be set.
pub fn run(
    container: &str,
    arguments: &[&str],
    input: Option<(&Path, &str)>,
    output: Option<(&str, &Path)>,
) -> anyhow::Result<String> {
    let mut create_arguments = vec!["create", "--name", container];
    create_arguments.extend_from_slice(arguments);
    command(&create_arguments)?;
    let result = (|| -> anyhow::Result<String> {
        if let Some((source, destination)) = input {
            copy_input(container, source, destination)?;
        }
        let stdout = command(&["start", "--attach", container])?;
        if let Some((source, destination)) = output {
            let destination_argument = destination
                .to_str()
                .context("container output path is not UTF-8")?;
            command(&["cp", &format!("{container}:{source}"), destination_argument])?;
            set_permissions(destination)?;
        }
        Ok(stdout)
    })();
    let cleanup = command(&["rm", "-f", "-v", container]);
    let stdout = result?;
    cleanup?;
    Ok(stdout)
}

fn execute_command(arguments: &[&str]) -> anyhow::Result<Output> {
    let engine = env::var_os("CONTAINER_ENGINE").unwrap_or_else(|| "docker".into());
    Command::new(&engine)
        .args(arguments)
        .output()
        .with_context(|| format!("run {} {}", engine.to_string_lossy(), arguments.join(" ")))
}

fn set_permissions(path: &Path) -> anyhow::Result<()> {
    #[cfg(unix)]
    fs::set_permissions(path, fs::Permissions::from_mode(0o644))
        .with_context(|| format!("set permissions on {}", path.display()))?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}
