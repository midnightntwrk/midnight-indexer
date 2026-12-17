-- SQLite stores rowid (dust_nullifiers.id) after the indexed byte, matching the
-- subscription's ORDER BY id and allowing subsequent pages to seek past the cursor.
CREATE INDEX dust_nullifiers_prefix_byte_idx ON dust_nullifiers (substr(nullifier, 1, 1));
