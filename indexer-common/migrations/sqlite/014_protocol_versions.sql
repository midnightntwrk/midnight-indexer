-- The history of protocol versions: a row for the first block of each run of blocks with the same
-- protocol version, genesis included. The chain can return to an earlier version, so a version can
-- have more than one row. `ledger_version` is the protocol version's ledger version.
CREATE TABLE protocol_versions (
  block_height INTEGER PRIMARY KEY REFERENCES blocks (id),
  protocol_version INTEGER NOT NULL,
  ledger_version INTEGER NOT NULL
);
