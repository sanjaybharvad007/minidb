"""Experiment 4: the storage engine.  (README, findings 7 to 10)

7. How full pages are after ascending and after random inserts, with and without the uneven split.
8. What a commit costs: rows per second against rows per transaction, with and without fsync.
9. Recovery time against the size of the log.
10. A rough comparison with SQLite, and the page cache.
"""
import os
import random
import sqlite3
import statistics
import time

from common import save, scratch

from dbtest import bench
from dbtest.client import Engine, remove


def fill(root):
    rows = []
    for order in ("ascending", "random"):
        for split in ("uneven at the right edge", "always in half"):
            path = root / "fill.db"
            remove(path)
            keys = list(range(1, 100_001))
            if order == "random":
                random.Random(1).shuffle(keys)
            with Engine(path, env={"DB_SPLIT": "half"} if split == "always in half" else None) as engine:
                engine.execute("CREATE TABLE t (id INTEGER PRIMARY KEY, v INTEGER, pad TEXT)")
                seconds = bench.load(engine, "t", (f"({k}, {k % 97}, '{'p' * 60}')" for k in keys))
                engine.execute("CHECKPOINT")
                report = next(line for line in engine.check() if line.startswith("table t"))
                pages = engine.stats()["pages"]
            rows.append({"order": order, "split": split, "fill_percent": int(report.split(", ")[-1].split("%")[0]), "pages": pages,
                         "megabytes": os.path.getsize(path) / 1e6, "rows_per_second": 100_000 / seconds})
            print(rows[-1], flush=True)
    return rows


def commits(root):
    rows = []
    total = 2000
    for sync in (True, False):
        for batch in (1, 10, 100, 1000):
            path = root / "commit.db"
            remove(path)
            with Engine(path, sync=sync) as engine:
                engine.execute("CREATE TABLE t (id INTEGER PRIMARY KEY, v INTEGER, pad TEXT)")
                begin = time.perf_counter()
                for start in range(0, total, batch):
                    values = ", ".join(f"({i}, {i % 13}, 'payload {i}')" for i in range(start, start + batch))
                    engine.execute(f"INSERT INTO t VALUES {values}")      # one statement, one transaction
                seconds = time.perf_counter() - begin
                frames = engine.stats()["frames_written"]
            rows.append({"fsync": sync, "rows_per_transaction": batch, "rows_per_second": total / seconds, "transactions_per_second": total / batch / seconds,
                         "log_pages_per_row": frames / total})
            print(rows[-1], flush=True)
    return rows


def recovery(root):
    rows = []
    for target in (200, 1000, 5000, 20000):
        path = root / "recovery.db"
        remove(path)
        with Engine(path) as engine:
            engine.execute("SET checkpoint_frames = 100000000")
            engine.execute("CREATE TABLE t (id INTEGER PRIMARY KEY, v INTEGER, pad TEXT)")
            next_id = 1
            while engine.stats()["wal_frames"] < target:
                engine.execute("INSERT INTO t VALUES " + ", ".join(f"({i}, {i % 13}, '{'p' * 100}')" for i in range(next_id, next_id + 200)))
                next_id += 200
            frames = engine.stats()["wal_frames"]
        samples = []
        for _ in range(5):
            begin = time.perf_counter()
            with Engine(path) as engine:
                engine.execute("SET checkpoint_frames = 100000000")
                count = engine.rows("SELECT COUNT(*) FROM t WHERE id = 1")
            samples.append((time.perf_counter() - begin) * 1000)
        with Engine(path) as engine:
            begin = time.perf_counter()
            engine.execute("CHECKPOINT")
            checkpoint_ms = (time.perf_counter() - begin) * 1000
        begin = time.perf_counter()
        with Engine(path) as engine:
            engine.rows("SELECT COUNT(*) FROM t WHERE id = 1")
        after = (time.perf_counter() - begin) * 1000
        rows.append({"log_frames": frames, "log_megabytes": frames * 4120 / 1e6, "open_ms": statistics.median(samples), "checkpoint_ms": checkpoint_ms,
                     "open_after_checkpoint_ms": after, "rows": next_id - 1, "found": count[0][0]})
        print(rows[-1], flush=True)
    return rows
