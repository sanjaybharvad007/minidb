# A relational database engine from scratch: B+tree storage, write-ahead log, crash recovery, SQL and a cost-based planner

`minidb` is a small SQL database written in Rust with no dependencies: a page cache, B+trees, a
write-ahead log with checkpoints and recovery, a SQL parser and executor with joins and aggregates,
and a planner that chooses access paths and join algorithms from statistics.

Building one is the easy half. The half this project is about is **showing that it is right**:

- **2,000 random workloads, 576,704 statements, run on minidb and on SQLite: every result identical.**
- **The engine killed at every one of its write operations, 4,968 times: every recovery correct.**
- Nine deliberate bugs planted in the engine, one at a time: the tests find all nine.

Everything ran on one Linux machine with two cores. Numbers are from those runs.

## Results in one table

| Question | Answer measured here |
|---|---|
| Does it give the same answers as SQLite? | 305,263 queries and 2.7 million result rows compared, 0 differences |
| Does it survive a crash at any point? | 2,968 single crashes and 2,000 double crashes, 0 violations of four properties |
| Do the tests find real bugs? | Planted bugs found in 21 to 78 of 100 workloads, and at 6 to 864 of 1,012 crash points |
| Did they find bugs nobody planted? | Yes: `0.0` and `-0.0` were distinct to `DISTINCT`; and two bugs in the tests themselves |
| When does an index beat a scan? | Below about 1.4% of the table. At 0.01%: 49 times faster. At 100%: 32 times slower |
| Does the planner choose well? | First guess: up to 27 times slower than the better plan. Calibrated, with histograms: at most 2.1 times |
| How full are the pages? | 49% after ascending inserts with plain splits; 100% with an uneven split at the right edge |
| What does a commit cost? | 6,400 rows/s at one row per transaction, 140,000 rows/s at a thousand |
| How does it compare with SQLite? | Twice as slow on a scan-and-group query; far slower on loading and on single lookups |

## Contents

1. [Technologies](#technologies)
2. [Quick start](#quick-start)
3. [How it works](#how-it-works)
4. [Findings](#findings)
5. [What did not work](#what-did-not-work)
6. [Limitations](#limitations)
7. [What was not run](#what-was-not-run)
8. [Reproducing the results](#reproducing-the-results)
9. [Repository layout](#repository-layout)
10. [Testing](#testing)
11. [References](#references)

## Technologies

All of these ran.

| Technology | Used for | Where |
|---|---|---|
| Rust (standard library only) | the whole engine | `engine/src/` |
| B+tree | tables and indexes | `engine/src/btree.rs` |
| Write-ahead log, checkpoints, recovery | durability and atomicity | `engine/src/pager.rs` |
| Fault-injecting file layer | crash simulation: lost and torn writes | `engine/src/vfs.rs` |
| Recursive-descent parser | SQL | `engine/src/sql.rs` |
| Three-valued logic, aggregates | expression evaluation | `engine/src/expr.rs` |
| Cost model, equi-depth histograms | access path and join choice | `engine/src/plan.rs` |
| Hash join, index nested-loop join | joins | `engine/src/exec.rs` |
| Python 3 | test machines, experiments | `dbtest/`, `experiments/` |
| SQLite (Python `sqlite3`) | reference for differential testing | `dbtest/fuzz.py` |
| SQL | the language implemented, and a demo session | `sql/demo.sql` |
| `cargo test`, pytest | tests | `engine/`, `tests/` |
| matplotlib | figures | `experiments/make_figures.py` |
| Make | build, test, results | `Makefile` |

Written but **not run**: the GitHub Actions workflow in `.github/workflows/ci.yml`.

## Quick start

```bash
pip install -r requirements.txt
make build        # cargo build --release
make test         # 33 Rust tests, 47 pytest tests
engine/target/release/minidb /tmp/demo.db < sql/demo.sql
```

From Python:

```python
from dbtest.client import Engine

with Engine("/tmp/shop.db") as db:
    db.execute("CREATE TABLE t (id INTEGER PRIMARY KEY, v INTEGER, name TEXT)")
    db.execute("INSERT INTO t VALUES (1, 10, 'a'), (2, 20, 'b'), (3, 20, NULL)")
    db.execute("CREATE INDEX t_v ON t(v)")
    db.execute("ANALYZE")
    print(db.rows("SELECT v, COUNT(*) FROM t GROUP BY v ORDER BY v"))   # [[10, 1], [20, 2]]
    print(db.explain("SELECT * FROM t WHERE v = 20"))
```

## How it works

Four documents hold the detail: `docs/storage.md`, `docs/sql.md`, `docs/optimizer.md`, `docs/testing.md`.

**Storage.** The database file is an array of 4,096-byte pages. A table is a B+tree keyed by its
primary key; an index is a B+tree keyed by the column value followed by the primary key.

**Transactions.** Changes stay in memory until commit. Commit appends the changed pages to a log, the
last marked as the commit, and syncs the log; only then is the client answered. A checkpoint later
copies the log into the database file, syncs it, and then empties the log. Recovery reads the log up
to the last commit whose checksum chain is intact. Nothing uncommitted is ever written to the database
file, so there is nothing to undo.

**SQL.** `CREATE TABLE`, `CREATE INDEX`, `INSERT`, `UPDATE`, `DELETE`, and `SELECT` with inner joins,
`WHERE`, `GROUP BY`, aggregates, `DISTINCT`, `ORDER BY`, `LIMIT`; `BEGIN`, `COMMIT`, `ROLLBACK`;
`EXPLAIN`, `ANALYZE`. NULL follows three-valued logic.

**Planner.** For each table: scan, primary key or index, by estimated cost. For each join: hash join
or index join. Estimates come from `ANALYZE`: row counts, distinct counts and 16-bucket histograms.

## Findings

### 1. 576,704 random statements, and SQLite agrees with every one

The generator in `dbtest/fuzz.py` writes a random schema and about 300 statements per workload. Each
statement runs on both engines; a statement must succeed on both or fail on both, and query results
must be equal, with `2` and `2.0` counted as different.

| | |
|---|---|
| workloads | 2,000 (half restart the engine every 60 statements) |
| statements | 576,704 |
| of which queries | 305,263 |
| result rows compared | 2,694,748 |
| inserts, updates, deletes | 120,682 / 59,696 / 35,671 |
| statements both engines refused | 7,798 |
| workloads with any difference | **0** |

During every workload the test also runs `ANALYZE` and switches planner settings at random on minidb
only. Since answers never changed, every access path and both join algorithms are covered.

**An all-clear only counts if the test can fail.** Four bugs were planted, one at a time:

| Planted bug | Found in, of 100 workloads |
|---|---|
| a hash join returns one match per key | 78 |
| UPDATE does not maintain indexes | 36 |
| `NULL AND false` gives NULL | 21 |
| an index range scan drops its end points | 46 |

**It also found a bug nobody planted.** In workload 114 of an early run, `SELECT DISTINCT` returned 60
rows where SQLite returned 59: an expression produced both `0.0` and `-0.0`, and minidb compared rows
for `DISTINCT` by their bytes. Values that compare equal now share a key in `DISTINCT`, `GROUP BY` and
indexes.

### 2. Killed at every write operation, it recovered correctly every time

The workload is a bank of 40 accounts and 40 transfers; each transfer is one transaction (debit,
credit, ledger row). It performs between 218 and 271 write, sync and truncate operations depending on
the checkpoint schedule. For every one of those operations, and four random seeds each, the engine was
run from nothing and made to die at exactly that operation, leaving the files as a power cut could:
unsynced writes lost from the end, the last write torn.

After each death the database was reopened and checked: every tree and index structurally sound,
balances summing to the starting total, every acknowledged transfer present, and the state exactly a
prefix of the transfers attempted.

| Schedule | Crash runs | Violations |
|---|---|---|
| checkpoint every 12 transfers | 1,012 | 0 |
| automatic checkpoint at 30 log frames | 1,084 | 0 |
| no checkpoint | 872 | 0 |
| two crashes in a row (crash, restart, continue, crash) | 2,000 | 0 |

### 3. The same test against five planted storage bugs, and the one it nearly missed

![Violations per planted defect](results/figures/crash_defects.png)

| Planted bug | Crash points with a violation, of 1,012 | What breaks |
|---|---|---|
| commit answers before the log is synced | 678 | acknowledged transfers are gone |
| checkpoint empties the log without syncing the database file | 551 | pages of zeros where tree nodes should be |
| checkpoint empties the log, then copies the pages | 108 | the same, in a narrower window |
| commit frame written before the transaction's other pages | 864 | half-applied transactions |
| recovery does not verify checksums | 6 | a torn page accepted as data |

The last row is the instructive one. With the first version of the crash model, the missing checksum
was found at **0 of 1,012** crash points. In that model a torn write only ever left a file shorter, and
a short last frame is ignored whether or not anyone checks its checksum. The bug became visible only
after the model was extended so that a torn write can also leave the file at its full new length with
zeros where the data never arrived, which is what a file system that journals metadata but not data
can do. A crash test is as strong as its model of what a crash does.

### 4. An index wins below about 1.4% of the table, and the first cost model was eight times off

![Scan against index](results/figures/access_path.png)

One query, `SELECT COUNT(*), SUM(w) FROM t WHERE v < X` on 200,000 rows, forced through each plan:

| Rows matched | Scan | Index | |
|---|---|---|---|
| 24 (0.01%) | 35.5 ms | 0.73 ms | index 49 times faster |
| 1,986 (1%) | 37.4 ms | 28.2 ms | about even |
| 6,012 (3%) | 41.5 ms | 87.3 ms | scan twice as fast |
| 200,000 (100%) | 89 ms | 2,817 ms | scan 32 times faster |

Every row found through the index is a separate descent of the table's tree. The planner models that
as a constant, the cost of one index lookup in units of one scanned row. The first version set it to
4, a guess. Measured, it is **32**. With the guess the planner used the index for ranges matching up
to 25% of the table and was up to 10.7 times slower than a scan. With 30 it switches at 3.3%, and one
wrong choice remains (the 3% row, 2.1 times slower).

### 5. On skewed data the calibrated planner was still up to 15 times off, until it got histograms

![Skew](results/figures/skew.png)

A second column holds values crowded towards zero: 10% of the rows have `z < 1`. A planner that knows
only the minimum and maximum assumes even spread and estimates 20 rows for `z < 1`. There are 19,946.

| Planner | Wrong choices, of 8 queries | Worst slowdown against the better plan |
|---|---|---|
| first guess (lookup cost 4) | 6 | 27.4 times |
| measured lookup cost | 4 | 14.6 times |
| measured lookup cost and 16-bucket histograms | 0 | 1.0 |

(The first two curves coincide for the first four queries.) With a histogram the estimate for `z < 1`
is 18,750.

### 6. Hash join or index join depends on the outer side, and the crossover is near 600 rows

![Joins](results/figures/joins.png)

Joining orders to 20,000 customers on the customers' primary key. With 10 orders the index join takes
0.26 ms and the hash join 9.1 ms, because the hash join reads all customers first. With 200,000 orders
the hash join takes 163 ms and the index join 5.8 s. The planner picks correctly at seven of eight
sizes; at 1,000 outer rows it still chooses the index join and is 1.7 times slower.

### 7. Half-splits leave ascending inserts with pages half empty

![Page fill](results/figures/fill.png)

Loading 100,000 rows in key order with ordinary half-splits leaves pages 49% full: once a page has
split, nothing is ever inserted into its left half again. Splitting unevenly when the overflow is at
the right edge of the tree brings that to 100%, halves the file (19.6 MB to 9.6 MB) and makes loading
41% faster (43,600 to 61,600 rows/s). Random insertion order gives 70% either way, the known result
for B-trees of about ln 2.

### 8. A commit costs one page per row unless rows share a transaction

![Commit cost](results/figures/commits.png)

At one row per transaction every insert writes a whole 4 KB page to the log: 6,400 rows/s. At 1,000
rows per transaction the same pages are written once for many rows (0.015 log pages per row) and the
rate is 140,000 rows/s, 22 times higher.

Turning off the sync at commit raises the single-row rate from 6,400 to 18,400 per second. That
difference is small because a sync on this machine takes about 0.1 ms; on a disk that really waits for
the platter or the flash, it would dominate.

### 9. Recovery time is proportional to the log

![Recovery](results/figures/recovery.png)

Opening a database with an 82 MB log takes 107 ms, against 2 ms after a checkpoint: recovery reads and
checksums every frame. This is the argument for checkpointing regularly, and the default is every
1,000 frames (4 MB).

### 10. Against SQLite: half the speed on a scan, nowhere near on the rest

| 100,000 rows | SQLite | minidb | |
|---|---|---|---|
| load in one transaction | 0.047 s | 1.59 s | 34 times slower |
| scan, filter, group by | 11.7 ms | 23.5 ms | 2.0 times slower |
| one lookup by primary key | 5.5 µs | 57.5 µs | 10 times slower |

Same answer on the query. The comparison is not like for like: SQLite runs inside the Python process
with bound parameters, while minidb is a separate process that receives SQL text through a pipe and
answers in JSON. The load and lookup rows mostly measure that. The scan row is the closest to a
comparison of engines.

The page cache made no measurable difference to lookups: with 16 pages of cache 41% of page reads
missed, with 4,096 pages 13%, and a lookup took 57 to 61 µs in both, because a miss is served from the
operating system's cache.

## What did not work

- **A lookup cost of 4.** A guess, eight times too low (finding 4).
- **Minimum and maximum as the only statistics.** Estimates off by a factor of 1,000 on skewed data
  (finding 5).
- **A crash model with only short torn writes.** It could not see a missing checksum (finding 3).
- **A planted bug that could not be observed.** The first join defect made a hash join match NULL with
  NULL. No test noticed in 40 workloads, correctly: the join condition is evaluated again after the
  join and rejects those rows. The redundancy hides the bug. It was replaced by one that shows.
- **The fuzzer's own comparison.** Unordered results were sorted by a rounded key before comparing; two
  nearly equal reals tied and came out in different orders. Eight of 2,000 workloads "failed" for that
  reason alone. Sorting by exact values fixed it; all eight pass.
- **The crash test's own client.** After a crash it resumed with the transfer after the one it had been
  sending, without asking whether that one had been committed, and reported lost transfers that were
  never lost. It now reads the ledger first, as a real client would have to.
- **Half-splits everywhere** (finding 7).

## Limitations

- **One connection, one writer.** No concurrency, no locks, no isolation levels.
- **Rows are limited to about 1,000 bytes**; there are no overflow pages.
- **Deleted space is not reused.** Nodes are not merged, pages are not freed, there is no vacuum.
- **The SQL subset is small:** inner joins only, no subqueries, no `HAVING`, no `LEFT JOIN`, no `DROP`,
  no `ALTER`. Every table needs an integer primary key.
- **Join order is not optimised**; tables are joined as written.
- **Results are materialised in memory** between execution steps.
- **Uncommitted changes must fit in memory**, since they are never written before commit.
- **The crash model loses writes from the end only.** A disk that drops an earlier write and keeps a
  later one, or corrupts data that was already synced, is not simulated.
- **Agreement with SQLite was tested inside the generator's range:** typed values, no integer overflow,
  reals that are multiples of 1/4. Outside it the two differ by design in places (minidb enforces
  column types; SQLite does not).
- **Timings are from a shared two-core machine**, medians of five; `fsync` there is fast.

## What was not run

- GitHub Actions.
- Anything on macOS, Windows or ARM. The file layer uses Unix positional reads and writes.
- A real power cut. Crashes are simulated inside the engine's file layer, plus `kill -9` in one test.
- Other reference databases. Only SQLite, in the version that ships with Python 3.13.

## Reproducing the results

```bash
make build
make results      # about 12 minutes
```

Or one script at a time from `experiments/`: `exp_fuzz.py` (finding 1), `exp_crash.py` (2, 3),
`exp_planner.py` (4, 5, 6), `exp_storage.py` (7 to 10), `make_figures.py`. Each writes a JSON file in
`results/`. The fuzz and crash experiments are seeded and repeat exactly; timings will differ.

## Repository layout

```
engine/src/vfs.rs        files, and the crash model
engine/src/pager.rs      page cache, write-ahead log, commit, checkpoint, recovery
engine/src/btree.rs      the tree, its splits and its structural check
engine/src/value.rs      values, row encoding, order-preserving key encoding
engine/src/sql.rs        tokens, syntax tree, parser
engine/src/expr.rs       expression evaluation, aggregates
engine/src/catalog.rs    tables, indexes, statistics
engine/src/plan.rs       bounds, selectivity, access path choice
engine/src/exec.rs       binding, joins, grouping, ordering, writes, verification
engine/src/main.rs       the command-line program
engine/tests/storage.rs  the tree and the pager against simple models
dbtest/client.py         start the engine and talk to it
dbtest/fuzz.py           differential testing against SQLite
dbtest/crash.py          crash testing with the bank workload
experiments/             one script per group of findings, and the figures
results/                 JSON and PNG from the runs reported above
docs/                    storage, SQL, planner, testing
```

## Testing

| Suite | Tests | What it covers |
|---|---|---|
| `cargo test`, unit | 24 | parser and its errors, three-valued logic, arithmetic, aggregates, value and key encodings, bounds, selectivity, histograms, plan choice |
| `cargo test`, `tests/storage.rs` | 9 | tree against a sorted map over 30,000 operations, scans, large entries, reopen, rollback, checkpoint, a damaged log, a 16-page cache, page fill |
| `tests/test_sql.py` | 23 | statements, NULL, grouping, joins under every plan, index maintenance, transactions, failed statements, errors, restart, `kill -9` |
| `tests/test_planner.py` | 5 | what `EXPLAIN` says and that it follows the statistics |
| `tests/test_fuzz_and_crash.py` | 19 | six workloads against SQLite; a crash at every operation; double crashes; every planted bug found |

## References

- C. Mohan et al. ARIES: A Transaction Recovery Method Supporting Fine-Granularity Locking and Partial Rollbacks Using Write-Ahead Logging. ACM TODS, 1992.
- SQLite documentation: Write-Ahead Logging; the file format; the query planner. The log design here follows SQLite's.
- P. Selinger et al. Access Path Selection in a Relational Database Management System. SIGMOD 1979.
- D. Comer. The Ubiquitous B-Tree. ACM Computing Surveys, 1979.
- T. Pillai et al. All File Systems Are Not Created Equal: On the Complexity of Crafting Crash-Consistent Applications. OSDI 2014.
- W. McKeeman. Differential Testing for Software. Digital Technical Journal, 1998.
- MIT 6.5830 Database Systems, whose labs this resembles in scope. No code from it is used.
