-- Scope dust_generation_info rows to the incarnation of the DUST generation
-- tree they belong to.
--
-- The ledger 8 -> 9 state translation wipes dust state (midnight-node #2012,
-- backported as #2057): `first_free` returns to zero and the node replays only
-- cNIGHT's slice of the generating set. Rows written before that wipe are dead,
-- but nothing retires them -- the wipe happens inside the state translation, not
-- via a transaction, so no DustGenerationDtimeUpdate event fires. Left mixed
-- with the replayed rows they double-count NIGHT balances and carry
-- generation/commitment tree indices that now name different leaves.
--
-- `dust_epoch` separates them. It is bumped only by a fork that actually wipes
-- dust (see `LedgerVersion::dust_epoch`), so it stays stable across ledger
-- majors that leave dust alone. The chain-indexer stamps each row with the epoch
-- of the transaction that produced it; a database indexed before is refused and
-- reindexed, so there are no existing rows to backfill.

--------------------------------------------------------------------------------
-- dust_generation_info
--------------------------------------------------------------------------------
ALTER TABLE dust_generation_info ADD COLUMN dust_epoch INTEGER NOT NULL DEFAULT 0;

-- Serves the per-owner epoch-scoped range scan behind the dustGenerations
-- subscription, which pages on generation_index within one epoch.
CREATE INDEX dust_generation_info_owner_epoch_generation_index_idx
    ON dust_generation_info (owner, dust_epoch, generation_index);

-- Identifies a generation as the ledger does: by its leaf in the epoch's
-- generation tree. A dtime update names the leaf it updates, and a tree never
-- reuses a leaf, whereas under ledger 8 one NIGHT UTXO can back two generations
-- in an epoch, under different DUST owners. Serves both the chain-indexer's
-- dtime updates and the API's dtime-update join.
CREATE UNIQUE INDEX dust_generation_info_epoch_generation_index_idx
    ON dust_generation_info (dust_epoch, generation_index);
