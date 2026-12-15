-- An unshielded UTXO identifier (intent_hash, output_index) is unique only among unspent UTXOs:
-- once a UTXO is spent, a later transaction may create one with the same identifier. Spent UTXOs
-- are kept as history, so the identifier is unique only where spending_transaction_id IS NULL.
--
-- SQLite cannot drop a table constraint in place, so rebuild the table, keeping every row and id,
-- and recreate its indexes (001 and 009). No other table references unshielded_utxos.

--------------------------------------------------------------------------------
-- unshielded_utxos
--------------------------------------------------------------------------------
CREATE TABLE unshielded_utxos_new (
  id INTEGER PRIMARY KEY,
  creating_transaction_id INTEGER NOT NULL REFERENCES transactions (id),
  spending_transaction_id INTEGER REFERENCES transactions (id),
  owner BLOB NOT NULL,
  token_type BLOB NOT NULL,
  value BLOB NOT NULL,
  intent_hash BLOB NOT NULL,
  output_index INTEGER NOT NULL,
  ctime INTEGER,
  initial_nonce BLOB NOT NULL,
  registered_for_dust_generation INTEGER NOT NULL
);

INSERT INTO unshielded_utxos_new (
  id, creating_transaction_id, spending_transaction_id, owner, token_type, value,
  intent_hash, output_index, ctime, initial_nonce, registered_for_dust_generation
)
SELECT id, creating_transaction_id, spending_transaction_id, owner, token_type, value,
       intent_hash, output_index, ctime, initial_nonce, registered_for_dust_generation
FROM unshielded_utxos;

-- Dropping the table drops its indexes too.
DROP TABLE unshielded_utxos;
ALTER TABLE unshielded_utxos_new RENAME TO unshielded_utxos;

CREATE INDEX unshielded_creating_idx ON unshielded_utxos (creating_transaction_id);
CREATE INDEX unshielded_spending_idx ON unshielded_utxos (spending_transaction_id);
CREATE INDEX unshielded_owner_idx ON unshielded_utxos (owner);
CREATE INDEX unshielded_token_type_idx ON unshielded_utxos (token_type);
CREATE INDEX unshielded_owner_creating_idx ON unshielded_utxos (owner, creating_transaction_id);
CREATE INDEX unshielded_owner_spending_idx ON unshielded_utxos (owner, spending_transaction_id);
CREATE UNIQUE INDEX unshielded_utxos_live_key ON unshielded_utxos (intent_hash, output_index)
WHERE spending_transaction_id IS NULL;
