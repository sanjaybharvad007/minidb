"""Experiment 3: does the planner choose well?  (README, findings 4, 5 and 6)

4. Index or scan: one range query at ten selectivities, forced each way and left to the planner.
5. The same on skewed data, where the planner's assumption of evenly spread values is wrong.
6. Hash join or index join, as the outer side grows.
"""
import random

from common import save, scratch

from dbtest import bench
from dbtest.client import Engine

ROWS = 200_000


def build(path):
    rng = random.Random(1)
    engine = Engine(path, cache_pages=20000)
    engine.execute("CREATE TABLE t (id INTEGER PRIMARY KEY, v INTEGER, z INTEGER, w INTEGER, pad TEXT)")
    # v is spread evenly over 0..9999; z = 10000 u^4 crowds towards zero: a quarter of the rows have z < 39.
    seconds = bench.load(engine, "t", (f"({i}, {rng.randrange(10000)}, {int(10000 * rng.random() ** 4)}, {rng.randrange(100)}, '{'p' * 40}')" for i in range(1, ROWS + 1)))
    engine.execute("CREATE INDEX t_v ON t(v)")
    engine.execute("CREATE INDEX t_z ON t(z)")
    engine.execute("CREATE TABLE customers (id INTEGER PRIMARY KEY, credit INTEGER, name TEXT)")
    bench.load(engine, "customers", (f"({i}, {rng.randrange(1000)}, 'customer {i}')" for i in range(1, 20001)))
    engine.execute("CREATE TABLE orders (id INTEGER PRIMARY KEY, customer INTEGER, amount INTEGER)")
    bench.load(engine, "orders", (f"({i}, {rng.randrange(1, 20001)}, {rng.randrange(500)})" for i in range(1, ROWS + 1)))
    engine.execute("ANALYZE")
    engine.execute("CHECKPOINT")
    return engine, seconds


CONFIGURATIONS = {
    # name: (lookup cost, histograms)
    "first guess": (4, "off"),
    "measured lookup cost": (30, "off"),
    "measured lookup cost and histograms": (30, "on"),
}
