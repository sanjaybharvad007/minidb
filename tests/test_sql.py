"""SQL behaviour through the command-line engine."""
import pytest

from dbtest.client import Engine, SqlError


def test_create_insert_select(db):
    db.execute("CREATE TABLE t (id INTEGER PRIMARY KEY, name TEXT, score REAL)")
    assert db.execute("INSERT INTO t VALUES (1, 'ada', 9.5), (2, 'bob', NULL), (3, 'cy', 7)")["changed"] == 3
    answer = db.execute("SELECT * FROM t ORDER BY id")
    assert answer["columns"] == ["id", "name", "score"]
    assert answer["rows"] == [[1, "ada", 9.5], [2, "bob", None], [3, "cy", 7.0]]
    assert isinstance(answer["rows"][2][2], float), "an integer stored in a REAL column comes back as a real"
