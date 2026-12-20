-- A short session: build/run with   engine/target/release/minidb /tmp/demo.db < sql/demo.sql
CREATE TABLE customers (id INTEGER PRIMARY KEY, name TEXT, city TEXT)
CREATE TABLE orders (id INTEGER PRIMARY KEY, customer INTEGER, total REAL, status TEXT)
INSERT INTO customers VALUES (1, 'Ada', 'Lyon'), (2, 'Bo', 'Oslo'), (3, 'Cy', 'Lyon')
INSERT INTO orders VALUES (1, 1, 20.0, 'paid'), (2, 1, 5.5, 'open'), (3, 2, 12.0, 'paid'), (4, 3, 7.25, 'paid'), (5, 3, NULL, 'open')
CREATE INDEX orders_customer ON orders(customer)
ANALYZE
SELECT c.city, COUNT(*) AS orders, SUM(o.total) AS total FROM orders o JOIN customers c ON o.customer = c.id WHERE o.status = 'paid' GROUP BY c.city ORDER BY total DESC
EXPLAIN SELECT * FROM orders o JOIN customers c ON o.customer = c.id WHERE o.id = 3
BEGIN
UPDATE orders SET status = 'paid', total = 9.0 WHERE id = 5
SELECT id, total FROM orders WHERE status = 'open'
ROLLBACK
SELECT id, total FROM orders WHERE status = 'open' ORDER BY id
.check
.stats
