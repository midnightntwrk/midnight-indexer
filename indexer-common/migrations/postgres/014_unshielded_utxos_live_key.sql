-- An unshielded UTXO identifier (intent_hash, output_index) is unique only among unspent UTXOs:
-- once a UTXO is spent, a later transaction may create one with the same identifier. Spent UTXOs
-- are kept as history, so the identifier is unique only where spending_transaction_id IS NULL.
--
-- sqlx runs this migration in one transaction. Building the index takes a SHARE lock, which
-- blocks writes to unshielded_utxos but not reads. Dropping the constraint comes last, so its
-- ACCESS EXCLUSIVE lock, which blocks reads too, is held only briefly before the commit, and the
-- old constraint guards the table until the new index is in place. That lock waits for reads of
-- unshielded_utxos already running, and reads arriving meanwhile queue behind it; the API's reads
-- are short, so the wait is too.

--------------------------------------------------------------------------------
-- unshielded_utxos
--------------------------------------------------------------------------------
CREATE UNIQUE INDEX unshielded_utxos_live_key ON unshielded_utxos (intent_hash, output_index)
WHERE spending_transaction_id IS NULL;

ALTER TABLE unshielded_utxos DROP CONSTRAINT unshielded_utxos_intent_hash_output_index_key;
