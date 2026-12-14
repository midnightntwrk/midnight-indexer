# Positions

A position names a point in the chain's order of one kind of item. Subscriptions take one in
`from` to start there. Their items carry their own position fields, and, except in `bridgeEvents`,
`shieldedNullifierTransactions` and `dustNullifierTransactions`, the position of the last item
matching the filter in `last`.
A position means the same point on every indexer instance, and it stays valid across reindexes,
because it is derived from the chain, not from the indexer's database.

Three scalars, one per kind of stream:

| Scalar | Variants | Taken by |
|---|---|---|
| `LedgerEventPosition` | `Block(height)`, `Event(height, transactionIndex, eventIndex)` | `dustLedgerEvents`, `zswapLedgerEvents`, `contractEvents` |
| `TransactionPosition` | `Block(height)`, `Transaction(height, transactionIndex)` | `unshieldedTransactions`, `dustNullifierTransactions`, `shieldedNullifierTransactions`, `ConnectOptions.from` |
| `BlockEventPosition` | `Block(height)`, `Event(height, eventIndex)` | `bridgeEvents` |

- `height` is the block height.
- `transactionIndex` is the transaction's index among the block's transactions, in execution order.
- For a ledger event, `eventIndex` is its index in its transaction's ledger events. For a bridge
  event, it is its index among the block's Substrate events (`System.Events`).

These are the same values as the `blockHeight`, `transactionIndex` and `eventIndex` fields of the
streamed items, so a client can build a position from an item it has.

## Encoding

A position is a string: the format version `1`, then each component, an unsigned 32-bit integer, as
exactly 7 digits of base32hex (RFC 4648 section 7: `0123456789ABCDEFGHIJKLMNOPQRSTUV`), most
significant digit first. The number of components, and so the length, gives the variant:

| Components | Length | Variant |
|---|---|---|
| 1 | 8 | `Block` |
| 2 | 15 | `Transaction` or `Event` of a `BlockEventPosition` |
| 3 | 22 | `Event` of a `LedgerEventPosition` |

For example:

- `Block(3,700,000)` is `1003GT90`: 3,700,000 is `003GT90` in base32hex.
- `Event(3,700,000, 5, 2)` is `1003GT9000000050000002`.

Only this canonical form is accepted: uppercase digits, the exact length of a variant the argument
takes, and no component above 4,294,967,295. Anything else is an error, and so is a variant the
argument does not take, such as a `TransactionPosition` of 22 characters.

Because every component has a fixed width and the digits sort like their values, positions sort in
chain order when compared as strings, and a block's position is a prefix of the positions in it:
`Block(h)` < `Event(h, 0, 0)` < `Event(h, 0, 1)` < `Block(h + 1)`. Clients may compare positions;
they should not otherwise depend on the format, which the version digit lets change.

## Starting from a position

A stream started `from` a position begins at the first matching item at or after that point:

- `Block(h)` is the start of block `h`, before its first item.
- An item's position starts at that item if it exists and matches the filter, and otherwise at the
  next one that does. A position need not name an existing item, so it is never an error that it
  does not.
- For a ledger event, a position whose transaction has no event at or after `eventIndex` starts at
  the first event of a later transaction.
- A position beyond the tip starts at the next item indexed.

To resume a stream, pass the position of the last item received with its index increased by one,
or that item's position itself to receive it again.

`shieldedNullifierTransactions` and `dustNullifierTransactions` are the exception: each of their
items is one nullifier match, but its position names only the transaction, and a transaction can
match several nullifiers. To resume one of them, pass the position of the last item's transaction
itself, so its remaining matches are not lost, and drop the items repeated from before, those
whose transaction and nullifier were already received.

## The last item

`last` is the position of the last item matching the stream's filter when the indexer read the
page of items the item came in: a snapshot per page. While a page is being consumed, more items may
be indexed, so `last` can trail the tip; the next page, read once this one is consumed, carries a
newer one. An item whose position equals its `last` was the last one when its page was read, not
necessarily the last one now: keep consuming the stream to stay at the tip.

## Gaps

Indices and positions count what the chain emitted, not what the indexer stores or what a stream
matches, so they have gaps:

- ledger event variants the indexer does not store: `ContractDeploy`, and `ContractLog` on ledger 8;
- Substrate events the indexer does not index: every event in `System.Events` that is not a bridge
  event;
- contract actions that did not apply: those of segments that failed, and of transactions that
  failed at dispatch;
- items a filtered stream does not match, such as another grouping's ledger events or another
  address's transactions.

Gaps are expected and carry no meaning. Do not assume consecutive items have consecutive indices;
rely only on their order. Because indices count what the chain emitted, the indexer storing more
later fills gaps rather than renumbering, so a position stays valid. To check that a stream is
complete, recompute from the chain; do not look for holes.

## Deprecated ids

The integer ids that streams exposed and took before positions (`id`, `maxId`, `transactionId`,
`highestTransactionId`, `ConnectOptions.startIndex` and the like) are deprecated. They keep their
behaviour, with `0` meaning "from the start", and have the same gaps. Each is the indexer's
internal key plus one: a count of the items of its kind since genesis, not an index within a block
or transaction, so unlike a position it does not say where in the chain the item is.
