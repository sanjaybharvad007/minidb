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
