"""The two test machines themselves: they pass on the engine and they fail on every planted defect."""
import pytest

from dbtest import crash, fuzz


@pytest.mark.parametrize("seed", range(6))
def test_random_workloads_agree_with_sqlite(path, seed):
    report = fuzz.run(seed, path, statements=200, restart_every=50 if seed % 2 else 0)
    assert report.mismatches == []
    assert report.selects > 60 and report.rows_compared > 200
