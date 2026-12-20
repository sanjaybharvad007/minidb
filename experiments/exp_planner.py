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


def configure(engine, name):
    cost, histograms = CONFIGURATIONS[name]
    engine.execute(f"SET lookup_cost = {cost}")
    engine.execute(f"SET histograms = {histograms}")


def access(engine, column, limits):
    rows = []
    for limit in limits:
        sql = f"SELECT COUNT(*), SUM(w) FROM t WHERE {column} < {limit}"
        times = {}
        for mode in ("scan", "index"):
            engine.execute(f"SET plan = {mode}")
            times[mode], answer = bench.timed(engine, sql)
        engine.execute("SET plan = auto")
        best = min(times.values())
        row = {"limit": limit, "matched": answer[0][0], "fraction": answer[0][0] / ROWS, "scan_ms": times["scan"], "index_ms": times["index"],
               "best": "index" if times["index"] < times["scan"] else "scan", "planner": {}}
        for name in CONFIGURATIONS:
            configure(engine, name)
            plan = engine.explain(sql)[0]
            chose = "index" if plan.startswith("SEARCH") else "scan"
            # The planner's choice is one of the two plans just timed; its cost is that plan's time.
            row["planner"][name] = {"chose": chose, "estimated_rows": float(plan.split("(~")[1].split(" ")[0]), "regret": times[chose] / best}
        rows.append(row)
        print({k: v for k, v in row.items() if k != "planner"}, {n: (p["chose"], p["estimated_rows"], round(p["regret"], 1)) for n, p in row["planner"].items()}, flush=True)
    return rows


def joins(engine):
    rows = []
    for outer in (10, 100, 300, 1000, 5000, 20000, 60000, 200000):
        sql = f"SELECT COUNT(*), SUM(c.credit) FROM orders o JOIN customers c ON o.customer = c.id WHERE o.id <= {outer}"
        times = {}
        for mode in ("hash", "index"):
            engine.execute(f"SET join = {mode}")
            times[mode], answer = bench.timed(engine, sql)
        engine.execute("SET join = auto")
        best = min(times.values())
        row = {"outer_rows": outer, "joined": answer[0][0], "hash_ms": times["hash"], "index_ms": times["index"],
               "best": "index" if times["index"] < times["hash"] else "hash", "planner": {}}
        for name in ("first guess", "measured lookup cost and histograms"):
            configure(engine, name)
            chose = "index" if engine.explain(sql)[1].startswith("INDEX JOIN") else "hash"
            row["planner"][name] = {"chose": chose, "regret": times[chose] / best}
        rows.append(row)
        print({k: v for k, v in row.items() if k != "planner"}, {n: (p["chose"], round(p["regret"], 1)) for n, p in row["planner"].items()}, flush=True)
    return rows


def main():
    path = scratch("planner") / "planner.db"
    engine, load_seconds = build(path)
    print("loaded", ROWS, "rows in", round(load_seconds, 1), "s", flush=True)
    uniform = access(engine, "v", [1, 10, 30, 100, 300, 1000, 2000, 3000, 5000, 10000])
    # What one row through the index costs, in units of one scanned row, where both were measured well.
    scan_per_row = uniform[-1]["scan_ms"] / ROWS
    measured = [r["index_ms"] / r["matched"] / scan_per_row for r in uniform if r["matched"] >= 2000]
    skewed = access(engine, "z", [1, 5, 20, 100, 500, 2000, 5000, 10000])
    joined = joins(engine)
    engine.close()
    save("planner", {"rows": ROWS, "load_rows_per_second": ROWS / load_seconds, "uniform": uniform, "skewed": skewed, "joins": joined,
                     "first_guess_lookup_cost": 4.0, "measured_lookup_cost": sum(measured) / len(measured), "default_lookup_cost": 30.0})


if __name__ == "__main__":
    main()
