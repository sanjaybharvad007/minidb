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


def test_where_uses_three_valued_logic(db):
    db.execute("CREATE TABLE t (id INTEGER PRIMARY KEY, v INTEGER)")
    db.execute("INSERT INTO t VALUES (1, 5), (2, NULL), (3, 9)")
    assert db.rows("SELECT id FROM t WHERE v > 6") == [[3]]
    assert db.rows("SELECT id FROM t WHERE NOT v > 6") == [[1]], "NULL is neither greater nor not greater"
    assert db.rows("SELECT id FROM t WHERE v IS NULL") == [[2]]
    assert db.rows("SELECT COUNT(*), COUNT(v), SUM(v), AVG(v), MIN(v), MAX(v) FROM t") == [[3, 2, 14, 7.0, 5, 9]]


def test_aggregates_over_nothing(db):
    db.execute("CREATE TABLE t (id INTEGER PRIMARY KEY, v INTEGER)")
    assert db.rows("SELECT COUNT(*), SUM(v), MAX(v) FROM t") == [[0, None, None]]
    assert db.rows("SELECT v, COUNT(*) FROM t GROUP BY v") == []


def test_group_order_limit_distinct(shop):
    rows = shop.rows("SELECT status, COUNT(*) AS n, SUM(total) FROM orders GROUP BY status ORDER BY n DESC")
    assert [r[:2] for r in rows] == [["paid", 1800], ["open", 200]]
    assert shop.rows("SELECT DISTINCT city FROM customers ORDER BY city") == [["Lima"], ["Lyon"], ["Oslo"], ["Pune"]]
    assert shop.rows("SELECT id FROM orders ORDER BY total DESC, id LIMIT 3") == [[96], [193], [290]]
    assert shop.rows("SELECT id, total * 2 AS double FROM orders WHERE id <= 2 ORDER BY 2 DESC") == [[2, 2.0], [1, 1.0]]


def test_joins_give_the_same_rows_whatever_the_plan(shop):
    sql = "SELECT c.city, COUNT(*), SUM(o.total) FROM orders o JOIN customers c ON o.customer = c.id WHERE o.status = 'open' GROUP BY c.city ORDER BY 1"
    expected = shop.rows(sql)
    assert sum(row[1] for row in expected) == 200
    for setting in ("SET join = hash", "SET join = index", "SET plan = scan", "SET plan = index"):
        shop.execute(setting)
        assert shop.rows(sql) == expected, setting
    three = "SELECT COUNT(*) FROM customers a JOIN orders o ON o.customer = a.id JOIN customers b ON b.id = o.customer WHERE a.city = 'Oslo'"
    assert shop.rows(three) == [[500]]


def test_update_and_delete_keep_indexes_right(shop):
    assert shop.execute("UPDATE orders SET customer = 1 WHERE id <= 50")["changed"] == 50
    assert shop.rows("SELECT COUNT(*) FROM orders WHERE customer = 1") == [[60]]
    assert shop.execute("DELETE FROM orders WHERE customer = 1")["changed"] == 60
    assert shop.rows("SELECT COUNT(*) FROM orders WHERE customer = 1") == [[0]]
    shop.execute("SET plan = scan")
    assert shop.rows("SELECT COUNT(*) FROM orders") == [[1940]]
    assert any("orders_customer: 1940 entries" in line for line in shop.check())


def test_transactions(db):
    db.execute("CREATE TABLE t (id INTEGER PRIMARY KEY, v INTEGER)")
    db.execute("BEGIN")
    db.execute("INSERT INTO t VALUES (1, 1), (2, 2)")
    db.execute("CREATE TABLE gone (id INTEGER PRIMARY KEY)")
    db.execute("ROLLBACK")
    assert db.rows("SELECT COUNT(*) FROM t") == [[0]]
    with pytest.raises(SqlError, match="no such table: gone"):
        db.execute("SELECT * FROM gone")
    db.execute("BEGIN")
    db.execute("INSERT INTO t VALUES (1, 1)")
    db.execute("COMMIT")
    assert db.rows("SELECT * FROM t") == [[1, 1]]
    with pytest.raises(SqlError, match="no transaction is active"):
        db.execute("COMMIT")


def test_a_failed_statement_changes_nothing(db):
    db.execute("CREATE TABLE t (id INTEGER PRIMARY KEY, v INTEGER)")
    db.execute("INSERT INTO t VALUES (1, 1)")
    with pytest.raises(SqlError, match="UNIQUE constraint failed: t.id"):
        db.execute("INSERT INTO t VALUES (2, 2), (3, 3), (1, 9)")
    with pytest.raises(SqlError, match="UNIQUE"):
        db.execute("INSERT INTO t VALUES (5, 5), (5, 6)")
    with pytest.raises(SqlError, match="datatype mismatch"):
        db.execute("INSERT INTO t VALUES (7, 'seven')")
    with pytest.raises(SqlError, match="NOT NULL"):
        db.execute("INSERT INTO t VALUES (NULL, 1)")
    assert db.rows("SELECT * FROM t") == [[1, 1]]


@pytest.mark.parametrize("sql, message", [
    ("SELECT nope FROM t", "no such column: nope"),
    ("SELECT * FROM missing", "no such table: missing"),
    ("SELECT t.id FROM t JOIN t ON 1 = 1", "used for two tables"),
    ("SELECT id FROM t a JOIN t b ON a.id = b.id", "ambiguous column name: id"),
    ("SELECT SUM(SUM(v)) FROM t", "misuse of aggregate"),
    ("SELECT id FROM t WHERE COUNT(*) > 1", "misuse of aggregate"),
    ("UPDATE t SET id = 5", "primary key cannot be updated"),
    ("CREATE TABLE u (a INTEGER, b TEXT)", "exactly one INTEGER PRIMARY KEY"),
    ("CREATE TABLE t (id INTEGER PRIMARY KEY)", "already exists"),
    ("INSERT INTO t VALUES (1)", "has 2 columns but 1 values"),
    ("SELECT id FROM t ORDER BY 3", "out of range"),
    ("SELECT 9223372036854775807 + 1", "integer overflow"),
])
def test_errors(db, sql, message):
    db.execute("CREATE TABLE t (id INTEGER PRIMARY KEY, v INTEGER)")
    with pytest.raises(SqlError, match=message):
        db.execute(sql)
    assert db.rows("SELECT COUNT(*) FROM t") == [[0]], "the engine keeps working after an error"


def test_data_survives_restart_and_checkpoint(path):
    with Engine(path) as db:
        db.execute("CREATE TABLE t (id INTEGER PRIMARY KEY, v TEXT)")
        db.execute("INSERT INTO t VALUES " + ", ".join(f"({i}, 'row {i}')" for i in range(1, 3001)))
        db.execute("CREATE INDEX t_v ON t(v)")
    with Engine(path) as db:
        assert db.stats()["recovered_frames"] > 0
        assert db.rows("SELECT COUNT(*), MAX(id) FROM t") == [[3000, 3000]]
        db.execute("CHECKPOINT")
        assert db.stats()["wal_frames"] == 0
    with Engine(path) as db:
        assert db.stats()["recovered_frames"] == 0
        assert db.rows("SELECT id FROM t WHERE v = 'row 1234'") == [[1234]]
        assert len(db.check()) == 3


def test_kill_minus_nine_loses_only_the_open_transaction(path):
    db = Engine(path)
    db.execute("CREATE TABLE t (id INTEGER PRIMARY KEY, v INTEGER)")
    db.execute("INSERT INTO t VALUES (1, 1)")
    db.execute("BEGIN")
    db.execute("INSERT INTO t VALUES (2, 2)")
    db.kill()
    with Engine(path) as db:
        assert db.rows("SELECT * FROM t") == [[1, 1]]


def test_a_tiny_cache_gives_the_same_answers(path):
    with Engine(path, cache_pages=16) as db:
        db.execute("CREATE TABLE t (id INTEGER PRIMARY KEY, v INTEGER, pad TEXT)")
        for start in range(0, 6000, 1000):
            db.execute("INSERT INTO t VALUES " + ", ".join(f"({i}, {i % 7}, '{'p' * 80}')" for i in range(start, start + 1000)))
        assert db.rows("SELECT v, COUNT(*) FROM t GROUP BY v ORDER BY v") == [[v, len(range(v, 6000, 7))] for v in range(7)]
        assert db.stats()["cache_misses"] > 100
