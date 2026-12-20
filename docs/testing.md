# Testing

Two machines do most of the work. Both are checked against planted defects, because a test that has
never failed proves little.

## Differential testing against SQLite (`dbtest/fuzz.py`)

A generator produces a random schema and about 300 statements: inserts (some with duplicate keys),
updates, deletes, transactions that commit or roll back, index creation, and queries with filters,
arithmetic, grouping, ordering, limits and joins of up to three tables. Every statement runs on minidb
and on SQLite (Python's `sqlite3`), and the results must agree:

- a statement must succeed on both or fail on both;
- a query's rows must be equal, as a list when the query's order is fully determined and as a multiset
  otherwise, with `2` and `2.0` counted as different answers;
- at the end every table must be identical and minidb's own structural check must pass.

Between statements the test randomly runs `ANALYZE` and changes planner settings on minidb. Neither may
change an answer, so every access path and join algorithm is compared with SQLite too. Half of the
workloads also restart minidb every 60 statements, so the data passes through the log, checkpoints and
recovery.

The generator stays where the two engines are meant to agree: typed values in typed columns, integer
arithmetic that cannot overflow, reals that are multiples of 1/4 so that sums are exact in any order,
and `%` only between integers.

### Planted SQL defects

| `DB_DEFECT` | Mistake |
|---|---|
| `join-first` | a hash join returns one match per key |
| `stale-index` | UPDATE does not maintain indexes |
| `and-null` | `NULL AND false` gives NULL |
| `between-exclusive` | an index range scan drops the rows at its end points |

## Crash testing (`dbtest/crash.py`)

The workload is a bank: every transfer is one transaction that debits one account, credits another and
inserts a ledger row. The workload is run once to count its write, sync and truncate operations. Then,
for every such operation, it is run again with the engine set to die at exactly that operation, with
the files left as docs/storage.md describes. The database is reopened and must be:

| Property | Meaning |
|---|---|
| consistent | every tree and index passes the structural check, and an index finds what a scan finds |
| atomic | the balances sum to the starting total |
| durable | every transfer whose COMMIT was answered is in the ledger |
| exact | the ledger is a prefix of the transfers attempted, and the balances are exactly that prefix replayed |

A second mode crashes, restarts, continues the workload and crashes again.

## Unit tests

The Rust tests check the tree against a sorted map through 30,000 random operations, the value and key
encodings, the parser, three-valued logic and the cost model. The pytest suite checks SQL behaviour
through the command line, what `EXPLAIN` says, and both test machines against every planted defect.
