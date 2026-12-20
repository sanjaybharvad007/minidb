# Storage

Three layers, each in one file: `vfs.rs` (files and how they fail), `pager.rs` (pages, log, recovery),
`btree.rs` (ordered keys on pages).

## Files

The database is two files: `name` (pages of 4,096 bytes) and `name-wal` (the log).

Page 0 is a header: eight magic bytes and the number of pages. Page 1 is the root of the catalog tree.
Every other page is a tree node or unused.
