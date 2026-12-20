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
