"""What EXPLAIN says, and that the choice follows the statistics."""


def test_point_lookup_uses_the_primary_key(shop):
    plan = shop.explain("SELECT * FROM orders WHERE id = 77")
    assert plan == ["SEARCH orders BY PRIMARY KEY (id = 77) (~1 rows)"]
    before = shop.stats()
    assert shop.rows("SELECT customer FROM orders WHERE id = 77") == [[78]]
    after = shop.stats()
    assert after["rows_scanned"] == before["rows_scanned"] and after["row_lookups"] == before["row_lookups"] + 1
