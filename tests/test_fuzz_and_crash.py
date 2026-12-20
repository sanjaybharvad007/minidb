"""The two test machines themselves: they pass on the engine and they fail on every planted defect."""
import pytest

from dbtest import crash, fuzz


@pytest.mark.parametrize("seed", range(6))
def test_random_workloads_agree_with_sqlite(path, seed):
    report = fuzz.run(seed, path, statements=200, restart_every=50 if seed % 2 else 0)
    assert report.mismatches == []
    assert report.selects > 60 and report.rows_compared > 200


@pytest.mark.parametrize("defect", ["join-first", "stale-index", "and-null", "between-exclusive"])
def test_the_fuzzer_finds_planted_sql_defects(tmp_path, defect):
    found = 0
    for seed in range(12):
        found += bool(fuzz.run(seed, tmp_path / f"{seed}.db", statements=200, defect=defect).mismatches)
    assert found >= 1, f"{defect} went unnoticed in 12 workloads"


def test_comparison_is_strict_about_types_and_order():
    assert fuzz.same_rows([[1, "a"], [2, None]], [[2, None], [1, "a"]], ordered=False)
    assert not fuzz.same_rows([[1, "a"], [2, None]], [[2, None], [1, "a"]], ordered=True)
    assert not fuzz.same_rows([[2]], [[2.0]], ordered=True), "an integer is not a real"
    assert fuzz.same_rows([[0.1 + 0.2]], [[0.3]], ordered=True)
    assert not fuzz.same_rows([[1]], [[1], [1]], ordered=False)


@pytest.fixture(scope="module")
def plan():
    return crash.transfers(25, seed=3)


def test_crash_at_every_operation(path, plan):
    total = crash.count_operations(path, plan, checkpoint_every=8)
    assert total > 100
    died = 0
    for point in range(1, total + 1):
        result = crash.crash_run(path, plan, point, seed=point, checkpoint_every=8)
        assert result["violation"] is None, (point, result)
        died += result["died"]
    assert died == total, "every crash point must actually kill the engine"


def test_crashing_twice(path, plan):
    total = crash.count_operations(path, plan, checkpoint_every=8)
    for i, (first, second) in enumerate([(total // 5, total // 2), (total // 2, 3), (total - 4, total // 3), (7, 9), (total // 3, total // 3)]):
        result = crash.crash_run(path, plan, first, seed=i, checkpoint_every=8, second_crash_at=second)
        assert result["violation"] is None, (first, second, result)


@pytest.mark.parametrize("defect, properties", [
    ("no-wal-sync", {"durable"}),
    ("no-db-sync", {"consistent", "durable", "exact", "atomic"}),
    ("truncate-first", {"consistent", "durable", "exact", "atomic"}),
    ("commit-first", {"consistent", "durable", "exact", "atomic"}),
])
def test_crash_tests_find_planted_storage_defects(path, plan, defect, properties):
    total = crash.count_operations(path, plan, checkpoint_every=8)
    violated = set()
    for point in range(1, total + 1):
        violation = crash.crash_run(path, plan, point, seed=point, defect=defect, checkpoint_every=8)["violation"]
        if violation:
            violated.add(violation.split(":")[0])
    assert violated, f"{defect} went unnoticed"
    assert violated & properties, violated


def test_verify_notices_missing_money(path, plan):
    progress = crash.Progress()
    from dbtest.client import Engine
    with Engine(path) as engine:
        crash.workload(engine, plan, progress)
        engine.execute("UPDATE accounts SET balance = balance - 1 WHERE id = 1")
    assert crash.verify(path, plan, progress).startswith("atomic")


def test_a_flipped_byte_in_the_log_is_caught_by_the_checksum_and_missed_without_it(path):
    from dbtest.client import Engine
    with Engine(path) as engine:
        engine.execute("CREATE TABLE t (id INTEGER PRIMARY KEY, v TEXT)")
        engine.execute("INSERT INTO t VALUES (1, 'first')")
        engine.execute("INSERT INTO t VALUES (2, 'second')")
    wal = str(path) + "-wal"
    data = bytearray(open(wal, "rb").read())
    at = data.rindex(b"second")
    data[at] ^= 0x01                       # 's' becomes 'r' inside the last committed frame
    open(wal, "wb").write(bytes(data))
    with Engine(path, defect="no-checksum") as engine:
        assert engine.rows("SELECT v FROM t ORDER BY id") == [["first"], ["recond"]], "without the check the damage is served as data"
    open(wal, "wb").write(bytes(data))
    with Engine(path) as engine:
        assert engine.rows("SELECT v FROM t ORDER BY id") == [["first"]], "with it, the damaged commit is cut off"
        assert engine.stats()["discarded_bytes"] > 0
