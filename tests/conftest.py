import sys
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT))

from dbtest import client  # noqa: E402


def pytest_collection_modifyitems(config, items):
    if not client.BINARY.exists():
        skip = pytest.mark.skip(reason="run `make build` first")
        for item in items:
            item.add_marker(skip)


@pytest.fixture
def path(tmp_path):
    return tmp_path / "test.db"
