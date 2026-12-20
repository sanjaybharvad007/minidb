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
