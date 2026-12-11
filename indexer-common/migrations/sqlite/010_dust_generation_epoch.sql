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
-- majors that leave dust alone.
--
-- Existing rows are backfilled from the protocol version of the transaction
-- that produced them (>= 2_000_000 is ledger 9, see `ProtocolVersion::
-- ledger_version`), rather than all defaulting to the pre-fork epoch. That
-- matters for a deployment that already crossed the boundary on an older build:
-- its post-fork rows are stamped epoch 1 here, so the corrected queries return
-- the right answer straight after the upgrade instead of needing a re-index.

--------------------------------------------------------------------------------
-- dust_generation_info
--------------------------------------------------------------------------------
ALTER TABLE dust_generation_info ADD COLUMN dust_epoch INTEGER NOT NULL DEFAULT 0;

-- Backfill: ledger-9 transactions wrote into the post-wipe tree.
UPDATE dust_generation_info
SET dust_epoch = 1
WHERE transaction_id IN (
    SELECT id FROM transactions WHERE protocol_version >= 2000000
);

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
