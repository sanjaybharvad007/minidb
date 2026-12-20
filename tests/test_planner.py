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
