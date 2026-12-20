"""What EXPLAIN says, and that the choice follows the statistics."""


def test_point_lookup_uses_the_primary_key(shop):
    plan = shop.explain("SELECT * FROM orders WHERE id = 77")
    assert plan == ["SEARCH orders BY PRIMARY KEY (id = 77) (~1 rows)"]
    before = shop.stats()
    assert shop.rows("SELECT customer FROM orders WHERE id = 77") == [[78]]
    after = shop.stats()
    assert after["rows_scanned"] == before["rows_scanned"] and after["row_lookups"] == before["row_lookups"] + 1


def test_selective_equality_uses_the_index_and_a_wide_range_scans(shop):
    narrow = shop.explain("SELECT * FROM orders WHERE customer = 5")
    assert narrow == ["SEARCH orders USING INDEX orders_customer (customer = 5) (~10 rows)"]
    wide = shop.explain("SELECT * FROM orders WHERE customer > 20")
    assert wide[0].startswith("SCAN orders"), wide
    before = shop.stats()["rows_scanned"]
    shop.rows("SELECT * FROM orders WHERE customer = 5")
    assert shop.stats()["rows_scanned"] == before, "ten rows through the index, no scan"


def test_estimates_come_from_analyze(db):
    db.execute("CREATE TABLE t (id INTEGER PRIMARY KEY, v INTEGER)")
    db.execute("INSERT INTO t VALUES " + ", ".join(f"({i}, {i % 50})" for i in range(1, 5001)))
    db.execute("CREATE INDEX t_v ON t(v)")
    assert "no statistics" in db.explain("SELECT * FROM t WHERE v = 3")[0]
    db.execute("ANALYZE")
    assert db.explain("SELECT * FROM t WHERE v = 3") == ["SEARCH t USING INDEX t_v (v = 3) (~100 rows)"]
    assert db.explain("SELECT * FROM t WHERE v BETWEEN 0 AND 24")[0].startswith("SCAN t (~2")


def test_join_algorithm_follows_the_size_of_the_outer_side(shop):
    few = shop.explain("SELECT * FROM orders o JOIN customers c ON o.customer = c.id WHERE o.id < 5")
    assert few[1].startswith("INDEX JOIN: for each row, SEARCH customers BY PRIMARY KEY"), few
    many = shop.explain("SELECT * FROM orders o JOIN customers c ON o.customer = c.id")
    assert many[1].startswith("HASH JOIN on id"), many
    by_index = shop.explain("SELECT * FROM customers c JOIN orders o ON o.customer = c.id WHERE c.id = 3")
    assert "INDEX orders_customer" in by_index[1], by_index


def test_settings_force_a_plan(shop):
    shop.execute("SET plan = scan")
    assert shop.explain("SELECT * FROM orders WHERE id = 77")[0].startswith("SCAN orders")
    shop.execute("SET plan = index")
    assert shop.explain("SELECT * FROM orders WHERE customer > 20")[0].startswith("SEARCH orders USING INDEX")
    shop.execute("SET plan = auto")
    shop.execute("SET lookup_cost = 0.5")
    assert shop.explain("SELECT * FROM orders WHERE customer > 20")[0].startswith("SEARCH orders USING INDEX"), "cheap lookups make the index win"
