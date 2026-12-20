# The SQL subset

```
CREATE TABLE name (column TYPE [PRIMARY KEY], ...)      -- TYPE is INTEGER, REAL or TEXT
CREATE INDEX name ON table(column)
INSERT INTO table VALUES (expr, ...), ...
UPDATE table SET column = expr, ... [WHERE expr]
DELETE FROM table [WHERE expr]
SELECT [DISTINCT] item, ... [FROM table [alias] [JOIN table [alias] ON expr]...]
       [WHERE expr] [GROUP BY expr, ...] [ORDER BY expr [ASC|DESC], ...] [LIMIT n]
EXPLAIN SELECT ...
ANALYZE
BEGIN | COMMIT | ROLLBACK | CHECKPOINT
SET plan = auto|scan|index      SET join = auto|hash|index
SET lookup_cost = n             SET histograms = on|off      SET checkpoint_frames = n
```

Expressions: `+ - * / %`, comparisons, `AND OR NOT`, `IS [NOT] NULL`, `[NOT] BETWEEN`, `[NOT] IN (...)`,
`ABS LENGTH UPPER LOWER COALESCE`, and the aggregates `COUNT SUM AVG MIN MAX`.
