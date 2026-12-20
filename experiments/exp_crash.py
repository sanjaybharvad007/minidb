"""Experiment 2: crash at every write.  (README, findings 2 and 3)

The bank workload (40 transfers) is run once to count its write, sync and truncate operations; then it
is run again once per operation and per seed, dying at exactly that operation, and the recovered
database is checked for the four properties in dbtest/crash.py. Three checkpoint schedules, then two
crashes in a row, then the same against five planted defects.
"""
import random

from common import save, scratch

from dbtest import crash

SEEDS = 4
DEFECTS = {
    "no-wal-sync": "commit returns before the log is synced",
    "no-db-sync": "a checkpoint empties the log before the database file is synced",
    "truncate-first": "a checkpoint empties the log before copying the pages",
    "commit-first": "the commit frame is written before the transaction's other pages",
    "no-checksum": "recovery accepts log frames without verifying their checksums",
}


def sweep(path, plan, total, **options):
    violations, died, kinds, first = 0, 0, {}, None
    for seed in range(SEEDS):
        for point in range(1, total + 1):
            result = crash.crash_run(path, plan, point, seed=point * 10 + seed, **options)
            died += result["died"]
            if result["violation"]:
                violations += 1
                kind = result["violation"].split(":")[0]
                kinds[kind] = kinds.get(kind, 0) + 1
                first = first or {"crash_at": point, "violation": result["violation"]}
    return {"runs": SEEDS * total, "operations": total, "died": died, "violations": violations, "by_property": kinds, "first": first}


def main():
    path = scratch("crash") / "bank.db"
    plan = crash.transfers(40, seed=1)
    schedules = {
        "checkpoint every 12 transfers": {"checkpoint_every": 12},
        "automatic checkpoint at 30 log frames": {"auto_checkpoint": 30},
        "no checkpoint": {},
    }
    correct = []
    for name, options in schedules.items():
        total = crash.count_operations(path, plan, **options)
        row = {"schedule": name, **sweep(path, plan, total, **options)}
        correct.append(row)
        print(row, flush=True)

    total = crash.count_operations(path, plan, checkpoint_every=12)
    rng = random.Random(7)
    violations = 0
    for i in range(2000):
        result = crash.crash_run(path, plan, rng.randint(1, total), seed=i, checkpoint_every=12, second_crash_at=rng.randint(1, total))
        violations += result["violation"] is not None
    twice = {"runs": 2000, "violations": violations}
    print("two crashes", twice, flush=True)

    defects = []
    for defect, meaning in DEFECTS.items():
        row = {"defect": defect, "meaning": meaning, **sweep(path, plan, total, defect=defect, checkpoint_every=12)}
        defects.append(row)
        print(row, flush=True)
    # The same missing checksum under the weaker crash model, in which a torn write only ever shortens the file.
    weaker = {"defect": "no-checksum", "model": "torn writes never leave a zero-filled tail",
              **sweep(path, plan, total, defect="no-checksum", checkpoint_every=12, env={"DB_TORN": "short"})}
    print(weaker, flush=True)
    save("crash", {"correct": correct, "two_crashes": twice, "defects": defects, "weaker_model": weaker})


if __name__ == "__main__":
    main()
