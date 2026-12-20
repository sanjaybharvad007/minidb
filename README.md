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
