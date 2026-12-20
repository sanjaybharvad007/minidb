"""Experiment 1: random SQL on minidb and SQLite.  (README, finding 1)

2,000 workloads of about 300 statements each; half of them restart the engine every 60 statements so
that the data also passes through the log, checkpoints and recovery. Then the same test against four
planted defects, to show that an all-clear means something.
"""
import time

from common import save, scratch

from dbtest import fuzz

SEEDS = 2000
DEFECTS = {
    "join-first": "a hash join returns one match per key instead of all",
    "stale-index": "UPDATE does not maintain secondary indexes",
    "and-null": "NULL AND false evaluates to NULL instead of false",
    "between-exclusive": "an index range scan drops the rows at its two end points",
}


def main():
    root = scratch("fuzz")
    begin = time.time()
    totals = {"workloads": SEEDS, "statements": 0, "selects": 0, "rows_compared": 0, "both_refused": 0, "by_kind": {}, "with_mismatch": 0, "examples": []}
    for seed in range(SEEDS):
        report = fuzz.run(seed, root / "fuzz.db", statements=300, restart_every=60 if seed % 2 else 0)
        (root / "fuzz.db").unlink(missing_ok=True)
        (root / "fuzz.db-wal").unlink(missing_ok=True)
        totals["statements"] += report.statements
        totals["selects"] += report.selects
        totals["rows_compared"] += report.rows_compared
        totals["both_refused"] += report.both_refused
        for kind, count in report.by_kind.items():
            totals["by_kind"][kind] = totals["by_kind"].get(kind, 0) + count
        if report.mismatches:
            totals["with_mismatch"] += 1
            totals["examples"].append({"seed": seed, **report.mismatches[0]})
        if seed % 250 == 249:
            print(seed + 1, "workloads", totals["with_mismatch"], "with mismatches", flush=True)
    totals["seconds"] = time.time() - begin
    print({k: v for k, v in totals.items() if k != "examples"}, flush=True)

    defects = []
    for defect, meaning in DEFECTS.items():
        found, first, example = 0, None, None
        for seed in range(100):
            report = fuzz.run(seed, root / "defect.db", statements=300, defect=defect)
            (root / "defect.db").unlink(missing_ok=True)
            (root / "defect.db-wal").unlink(missing_ok=True)
            if report.mismatches:
                found += 1
                if first is None:
                    first, example = seed, report.mismatches[0]["sql"]
        defects.append({"defect": defect, "meaning": meaning, "workloads": 100, "found_in": found, "first_seed": first, "example": example})
        print(defects[-1], flush=True)
    save("fuzz", {"clean": totals, "defects": defects})


if __name__ == "__main__":
    main()
