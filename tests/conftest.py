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


@pytest.fixture
def db(path):
    engine = client.Engine(path)
    yield engine
    engine.close()


@pytest.fixture
def shop(db):
    """Two related tables with an index, analyzed: customers 1..200 and 2,000 orders."""
    db.execute("CREATE TABLE customers (id INTEGER PRIMARY KEY, name TEXT, city TEXT)")
    db.execute("CREATE TABLE orders (id INTEGER PRIMARY KEY, customer INTEGER, total REAL, status TEXT)")
    cities = ["Lyon", "Oslo", "Lima", "Pune"]
    db.execute("INSERT INTO customers VALUES " + ", ".join(f"({i}, 'customer {i}', '{cities[i % 4]}')" for i in range(1, 201)))
    for start in range(0, 2000, 500):
        rows = ", ".join(f"({i}, {i % 200 + 1}, {(i % 97) * 0.5}, '{'open' if i % 10 == 0 else 'paid'}')" for i in range(start + 1, start + 501))
        db.execute(f"INSERT INTO orders VALUES {rows}")
    db.execute("CREATE INDEX orders_customer ON orders(customer)")
    db.execute("ANALYZE")
    return db
