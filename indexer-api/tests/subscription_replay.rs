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

use futures::{TryStreamExt, poll};
use indexer_api::{
    domain::storage::{
        dust_generations::DustGenerationsStorage,
        ledger_events::{
            LedgerEventPhase::{CatchUp, Live},
            LedgerEventStorage,
        },
    },
    infra::storage::Storage,
};
use indexer_common::{
    domain::{
        LedgerEventGrouping::{Dust, Zswap},
        LedgerVersion,
    },
    infra::{
        migrations,
        pool::sqlite::{self, SqlitePool},
    },
};
use indoc::indoc;
use std::{num::NonZeroU32, time::Duration};
use tokio::time::timeout;

#[tokio::test]
async fn reconnects_leave_a_connection_for_live_events() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let pool = SqlitePool::new(sqlite::Config {
        cnn_url: dir.path().join("indexer.sqlite").display().to_string(),
        max_connections: 2,
        ..Default::default()
    })
    .await?;
    migrations::sqlite::run(&pool).await?;
    let storage = Storage::new(pool.clone());
    let other = storage.clone();

    // Stop one replay inside SQLite. Disconnect its client while the worker is
    // busy, and keep the spare connection until both new replays are queued.
    let spare = pool.acquire().await?;
    let mut connection = pool.acquire().await?;
    let (started, running) = tokio::sync::oneshot::channel();
    let (resume, paused) = std::sync::mpsc::channel();
    let mut started = Some(started);
    connection
        .lock_handle()
        .await?
        .set_progress_handler(1, move || {
            if let Some(started) = started.take() {
                let _ = started.send(());
                return paused.recv_timeout(Duration::from_secs(5)).is_ok();
            }
            true
        });
    drop(connection);

    let batch = NonZeroU32::MIN;
    let mut dust = Box::pin(storage.get_ledger_events(Dust, 10, batch, CatchUp).await);
    tokio::select! {
        result = dust.try_next() => anyhow::bail!("expected a paused read, got {result:?}"),
        result = timeout(Duration::from_secs(2), running) => result??,
    }
    drop(dust);
    let mut zswap = Box::pin(other.get_ledger_events(Zswap, 20, batch, CatchUp).await);
    let mut updates = Box::pin(
        other
            .get_dust_generation_dtime_updates(&[1], 0, 1, 0, batch, LedgerVersion::V9)
            .await,
    );
    assert!(poll!(zswap.try_next()).is_pending());
    assert!(poll!(updates.try_next()).is_pending());

    // If either queued replay reached SQLx it would get the spare first, so
    // the live read would time out while the replays remain unpolled.
    drop(spare);
    let mut live = Box::pin(storage.get_ledger_events(Dust, 30, batch, Live).await);
    assert!(
        timeout(Duration::from_secs(2), live.try_next())
            .await??
            .is_none()
    );

    // Cancelling the first waiter must let the next one through.
    drop(zswap);
    resume.send(())?;
    assert!(
        timeout(Duration::from_secs(2), updates.try_next())
            .await??
            .is_none()
    );
    Ok(())
}

#[tokio::test]
async fn short_snapshot_pages_finish_without_another_read() -> anyhow::Result<()> {
    let pool = SqlitePool::new(sqlite::Config {
        max_connections: 1,
        ..Default::default()
    })
    .await?;
    migrations::sqlite::run(&pool).await?;
    sqlx::raw_sql(indoc! {"
        INSERT INTO blocks (id, hash, height, protocol_version, parent_hash, timestamp,
                            zswap_merkle_tree_root, ledger_parameters, ledger_state_key)
        VALUES (1, zeroblob(32), 1, 2001000, zeroblob(32), 0, X'', X'', X'');
        INSERT INTO transactions (id, block_id, variant, hash, protocol_version, raw)
        VALUES (1, 1, 'Regular', zeroblob(32), 2001000, X'');
        INSERT INTO dust_generation_info (night_utxo_hash, value, owner, nonce, ctime,
                                          merkle_index, generation_index, dust_epoch, transaction_id,
                                          initial_value, backing_night)
        VALUES (zeroblob(32), zeroblob(16), X'01', zeroblob(32), 0, 1, 7, 1, 1, zeroblob(16), X'01'),
               (X'02', zeroblob(16), X'01', zeroblob(32), 1, 2, 9, 1, 1, zeroblob(16), X'02');
        INSERT INTO ledger_events (id, transaction_id, variant, grouping, raw, attributes)
        VALUES (1, 1, 'DustGenerationDtimeUpdate', 'Dust', X'',
            json_object('DustGenerationDtimeUpdate', json_object(
                'generation_info', json_object('night_utxo_hash', hex(zeroblob(32)),
                    'value', 1, 'owner', '01', 'nonce', hex(zeroblob(32)), 'ctime', 0, 'dtime', 1),
                'generation_index', 7, 'tree_insertion_path', '00')));
    "}).execute(&*pool).await?;

    let storage = Storage::new(pool.clone());
    let batch = NonZeroU32::new(3).unwrap();
    let mut updates = Box::pin(
        storage
            .get_dust_generation_dtime_updates(&[1], 0, 1, 0, batch, LedgerVersion::V9)
            .await,
    );
    assert_eq!(updates.try_next().await?.unwrap().generation_mt_index, 7);

    // Pausing after the end event must leave both the connection and replay slot free.
    let other = storage
        .get_ledger_events(Dust, 1, NonZeroU32::MIN, CatchUp)
        .await;
    let ids = other.map_ok(|event| event.id).try_collect::<Vec<_>>();
    assert_eq!(timeout(Duration::from_secs(2), ids).await??, [1]);

    let mut entries = Box::pin(
        storage
            .get_dust_generation_entries(&[1], 0, 12, batch, LedgerVersion::V9)
            .await,
    );
    assert_eq!(
        timeout(Duration::from_secs(2), entries.try_next())
            .await??
            .unwrap()
            .generation_mt_index,
        7
    );
    // Both pages are short. The buffered replacement and both ends of stream
    // must still be available after the database is gone.
    timeout(Duration::from_secs(2), pool.close()).await?;
    assert!(updates.try_next().await?.is_none());
    assert_eq!(entries.try_next().await?.unwrap().generation_mt_index, 9);
    assert!(entries.try_next().await?.is_none());
    Ok(())
}
