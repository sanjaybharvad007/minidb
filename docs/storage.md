# Storage

Three layers, each in one file: `vfs.rs` (files and how they fail), `pager.rs` (pages, log, recovery),
`btree.rs` (ordered keys on pages).

## Files

The database is two files: `name` (pages of 4,096 bytes) and `name-wal` (the log).

Page 0 is a header: eight magic bytes and the number of pages. Page 1 is the root of the catalog tree.
Every other page is a tree node or unused.

## The tree

A B+tree with byte-string keys and values.

- **Leaves** hold `(key, value)` entries in key order and a pointer to the next leaf.
- **Interior nodes** hold separators and children: child `i` holds the keys `k` with
  `separator[i-1] <= k < separator[i]`.
- A node is decoded from its page into vectors, changed, and encoded back. It splits when the encoding
  no longer fits a page. An entry (key plus value) may be at most 1,008 bytes, a quarter of a page, so
  that a split always leaves both halves within a page.
- **The root never moves.** When it splits, its left half is copied to a new page and the root becomes
  an interior node with two children. The catalog can therefore store root page numbers for good.
- **Splits are in half, except at the right edge.** A node that overflows because of an insertion at
  the very end of the tree gives up only its last entry. With keys arriving in ascending order, which
  is what an auto-incrementing primary key produces, half-splits would leave every page half empty for
  ever (README, finding 7).
- **Deletion removes the entry and nothing else.** Nodes are not merged and pages are not reused.

`btree::check` verifies order within nodes, that separators bound their subtrees, that all leaves are
at one depth and that the leaf chain visits the leaves in order. The crash tests run it after every
recovery.

A table is a tree keyed by the primary key (eight bytes, sign bit flipped, big-endian, so that byte
order is numeric order) with the encoded row as value. An index is a tree whose key is the encoded
column value followed by the row's primary key, with an empty value.

## Transactions and the log

A transaction changes pages in the cache only. Nothing it touches reaches either file before commit
(a "no-steal" cache), which is what makes recovery simple.

**Commit** appends every changed page to the log as a frame:

    page number (4) | commit marker: page count, or 0 (4) | salt (8) | checksum (8) | page (4096)

The last frame of the transaction carries the commit marker. Then the log is synced. Only after the
sync does the engine answer the client.

The checksum covers the frame's header and page and is seeded with the previous frame's checksum, so
frames only verify as a sequence starting at the log's header.

**Reading** a page looks in the cache, then in the log (an in-memory map from page number to the newest
committed frame), then in the database file.

**Checkpoint** copies the newest committed version of each logged page into the database file, syncs
the database file, and only then truncates the log and gives it a new salt. If the process dies
anywhere in between, the log is still complete and recovery simply uses it again.

**Rollback** drops the changed pages from the cache.

## Recovery

On open, the log is read from the start. Frames are accepted while the salt matches and the checksum
chain holds. Each commit frame makes the frames since the previous commit part of the map. Reading
stops at the first frame that fails, and everything after the last commit is cut off.

There is no undo phase, because nothing uncommitted was ever written to the database file, and no
redo into the database file either: the log simply stays in use until the next checkpoint.

## The crash model

With `DB_CRASH_AT=n` the engine dies at its n-th write, sync or truncate. Before it dies:

1. For each file, a random-length suffix of the writes made since that file's last sync is undone.
   Synced data always survives.
2. If the fatal operation is a write, a random prefix of it is applied. Half the time the file also
   gets its full new length, with zeros where the data never arrived.

This is a *prefix* model: writes are lost from the end. A real disk can also lose an earlier write and
keep a later one; that is not simulated. Point 2's zero-filled tail matters more than it looks: without
it, a missing checksum cannot be detected at all (README, finding 3).

## Planted defects

`DB_DEFECT` switches on one deliberate mistake, so that the tests can be tested:

| Name | Mistake |
|---|---|
| `no-wal-sync` | commit answers before the log is synced |
| `no-db-sync` | a checkpoint truncates the log without syncing the database file first |
| `truncate-first` | a checkpoint truncates the log, then copies the pages |
| `commit-first` | the commit frame is written first, the other pages after it |
| `no-checksum` | recovery accepts frames without verifying checksums |
| `join-first`, `stale-index`, `and-null`, `between-exclusive` | mistakes in the SQL layer, see docs/testing.md |
