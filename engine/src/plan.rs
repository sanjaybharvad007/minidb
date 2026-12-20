//! Choosing how to read a table and how to join: the cost model (docs/optimizer.md).
//!
//! Costs are in units of "one row read during a sequential scan". Looking a row up through an index
//! costs `lookup_cost` such units, because every match is a separate descent of the table's tree.
use crate::catalog::{Catalog, Kind, Table};
use crate::sql::Expr;
use crate::value::{compare, Value};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Auto,
    /// Never use an index or the primary key (for measurements).
    Scan,
    /// Use an index or the primary key whenever one applies.
    Index,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JoinMode {
    Auto,
    Hash,
    Index,
}

/// What reading one row through an index costs, in rows of a sequential scan. Measured, not guessed:
/// experiments/exp_planner.py reports the ratio on this machine, and the first guess of 4 was eight
/// times too low (README, finding 4).
pub const LOOKUP_COST: f64 = 30.0;

#[derive(Clone, Copy, Debug)]
pub struct Settings {
    pub mode: Mode,
    pub join: JoinMode,
    pub lookup_cost: f64,
    pub default_rows: f64,
    /// Use the histograms ANALYZE collected. Off: assume values are spread evenly between minimum and maximum.
    pub histograms: bool,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings { mode: Mode::Auto, join: JoinMode::Auto, lookup_cost: LOOKUP_COST, default_rows: 1000.0, histograms: true }
    }
}

/// The conditions on one column that an ordered structure can use: col = v, or low <= col <= high.
#[derive(Clone, Debug, Default)]
pub struct Bounds {
    pub equal: Option<Value>,
    pub low: Option<(Value, bool)>, // (value, inclusive)
    pub high: Option<(Value, bool)>,
}

impl Bounds {
    fn is_empty(&self) -> bool {
        self.equal.is_none() && self.low.is_none() && self.high.is_none()
    }

    fn tighten_low(&mut self, value: Value, inclusive: bool) {
        let replace = match &self.low {
            None => true,
            Some((old, old_inclusive)) => match compare(&value, old) {
                std::cmp::Ordering::Greater => true,
                std::cmp::Ordering::Equal => *old_inclusive && !inclusive,
                std::cmp::Ordering::Less => false,
            },
        };
        if replace {
            self.low = Some((value, inclusive));
        }
    }

    fn tighten_high(&mut self, value: Value, inclusive: bool) {
        let replace = match &self.high {
            None => true,
            Some((old, old_inclusive)) => match compare(&value, old) {
                std::cmp::Ordering::Less => true,
                std::cmp::Ordering::Equal => *old_inclusive && !inclusive,
                std::cmp::Ordering::Greater => false,
            },
        };
        if replace {
            self.high = Some((value, inclusive));
        }
    }
}

/// A literal as the column would store it, or None if it could never be stored there.
fn as_stored(kind: Kind, value: &Value) -> Option<Value> {
    match (kind, value) {
        (Kind::Integer, Value::Int(_)) | (Kind::Real, Value::Real(_)) | (Kind::Text, Value::Text(_)) => Some(value.clone()),
        (Kind::Real, Value::Int(i)) => Some(Value::Real(*i as f64)),
        _ => None,
    }
}

/// Collects, from the conditions on one table, the bounds they put on the column at `slot`.
pub fn bounds_for(conditions: &[Expr], slot: usize, kind: Kind) -> Bounds {
    let mut bounds = Bounds::default();
    for condition in conditions {
        match condition {
            Expr::Binary(op, left, right) => {
                let (op, literal) = match (&**left, &**right) {
                    (Expr::Slot(s), Expr::Literal(v)) if *s == slot => (*op, v),
                    // `5 < col` is `col > 5`.
                    (Expr::Literal(v), Expr::Slot(s)) if *s == slot => (
                        match *op {
                            "<" => ">",
                            "<=" => ">=",
                            ">" => "<",
                            ">=" => "<=",
                            other => other,
                        },
                        v,
                    ),
                    _ => continue,
                };
                let Some(value) = as_stored(kind, literal) else { continue };
                match op {
                    "=" => bounds.equal = Some(value),
                    ">" => bounds.tighten_low(value, false),
                    ">=" => bounds.tighten_low(value, true),
                    "<" => bounds.tighten_high(value, false),
                    "<=" => bounds.tighten_high(value, true),
                    _ => {}
                }
            }
            Expr::Between(value, low, high, false) => {
                if let (Expr::Slot(s), Expr::Literal(l), Expr::Literal(h)) = (&**value, &**low, &**high) {
                    if *s == slot {
                        if let (Some(l), Some(h)) = (as_stored(kind, l), as_stored(kind, h)) {
                            bounds.tighten_low(l, true);
                            bounds.tighten_high(h, true);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    bounds
}

/// The fraction of a table's rows expected to satisfy `bounds` on a column.
pub fn selectivity(table: &Table, column: usize, bounds: &Bounds, settings: &Settings) -> f64 {
    let rows = table.rows.map_or(settings.default_rows, |n| n as f64).max(1.0);
    let stats = table.stats.get(column).and_then(|s| s.as_ref());
    if bounds.equal.is_some() {
        return match stats {
            Some(s) if s.distinct > 0 => 1.0 / s.distinct as f64,
            _ if column == table.primary_key => 1.0 / rows,
            _ => 0.01,
        };
    }
    // A range. With a histogram, read the fraction off it.
    if let Some(s) = stats.filter(|s| settings.histograms && s.histogram.len() >= 2) {
        let below = |bound: &Option<(Value, bool)>, default: f64| bound.as_ref().and_then(|b| b.0.as_f64()).and_then(|x| s.fraction_below(x)).unwrap_or(default);
        let non_null = 1.0 - s.nulls as f64 / rows;
        return ((below(&bounds.high, 1.0) - below(&bounds.low, 0.0)) * non_null).clamp(1.0 / rows, 1.0);
    }
    // Without one, assume values are spread evenly between the column's minimum and maximum.
    if let Some(s) = stats {
        if let (Some(min), Some(max)) = (s.min.as_f64(), s.max.as_f64()) {
            let low = bounds.low.as_ref().and_then(|b| b.0.as_f64()).unwrap_or(min).max(min);
            let high = bounds.high.as_ref().and_then(|b| b.0.as_f64()).unwrap_or(max).min(max);
            if max > min {
                return ((high - low) / (max - min)).clamp(1.0 / rows, 1.0);
            }
        }
    }
    match (&bounds.low, &bounds.high) {
        (Some(_), Some(_)) => 0.1,
        _ => 0.33,
    }
}

#[derive(Clone, Debug)]
pub enum Access {
    Scan,
    PrimaryKey(Bounds),
    Index { name: String, root: u32, bounds: Bounds },
}

#[derive(Clone, Debug)]
pub struct AccessPlan {
    pub access: Access,
    pub cost: f64,
    /// Rows expected from the table after all of its own conditions.
    pub rows: f64,
    pub description: String,
}

fn describe(bounds: &Bounds, column: &str) -> String {
    let show = |v: &Value| v.to_json().replace('"', "'");
    if let Some(v) = &bounds.equal {
        return format!("{column} = {}", show(v));
    }
    let mut parts = Vec::new();
    if let Some((v, inclusive)) = &bounds.low {
        parts.push(format!("{column} {} {}", if *inclusive { ">=" } else { ">" }, show(v)));
    }
    if let Some((v, inclusive)) = &bounds.high {
        parts.push(format!("{column} {} {}", if *inclusive { "<=" } else { "<" }, show(v)));
    }
    parts.join(" AND ")
}

/// Picks the cheapest way to read `table` given the conditions that mention only it.
/// `offset` is the position of the table's first column in the row the conditions are bound to.
pub fn choose_access(catalog: &Catalog, table: &Table, conditions: &[Expr], offset: usize, settings: &Settings) -> AccessPlan {
    let total = table.rows.map_or(settings.default_rows, |n| n as f64).max(1.0);
    // Every condition filters; the ones no bound describes are guessed at one third each.
    let mut fraction = 1.0;
    let mut described = 0;
    for (i, column) in table.columns.iter().enumerate() {
        let bounds = bounds_for(conditions, offset + i, column.kind);
        if !bounds.is_empty() {
            fraction *= selectivity(table, i, &bounds, settings);
            described += 1;
        }
    }
    fraction *= (1.0f64 / 3.0).powi(conditions.len().saturating_sub(described) as i32);
    let rows = (total * fraction).max(1.0);
    let estimate = if table.rows.is_some() { "" } else { " (no statistics)" };

    let scan = AccessPlan { access: Access::Scan, cost: total, rows, description: format!("SCAN {} (~{:.0} of {:.0} rows){estimate}", table.name, rows, total) };
    let mut candidates = Vec::new();
    let pk = table.primary_key;
    let bounds = bounds_for(conditions, offset + pk, table.columns[pk].kind);
    if !bounds.is_empty() {
        let matched = (total * selectivity(table, pk, &bounds, settings)).max(1.0);
        let description = format!("SEARCH {} BY PRIMARY KEY ({}) (~{:.0} rows){estimate}", table.name, describe(&bounds, &table.columns[pk].name), matched);
        candidates.push(AccessPlan { access: Access::PrimaryKey(bounds), cost: 2.0 + matched, rows, description });
    }
    for index in catalog.indexes_of(&table.name) {
        let bounds = bounds_for(conditions, offset + index.column, table.columns[index.column].kind);
        if bounds.is_empty() {
            continue;
        }
        let matched = (total * selectivity(table, index.column, &bounds, settings)).max(1.0);
        let description =
            format!("SEARCH {} USING INDEX {} ({}) (~{:.0} rows){estimate}", table.name, index.name, describe(&bounds, &table.columns[index.column].name), matched);
        candidates.push(AccessPlan { access: Access::Index { name: index.name.clone(), root: index.root, bounds }, cost: 2.0 + matched * settings.lookup_cost, rows, description });
    }
    let best = candidates.into_iter().min_by(|a, b| a.cost.total_cmp(&b.cost));
    match (settings.mode, best) {
        (Mode::Scan, _) | (_, None) => scan,
        (Mode::Index, Some(best)) => best,
        (Mode::Auto, Some(best)) => {
            if best.cost < scan.cost {
                best
            } else {
                scan
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::{Column, ColumnStats, Index};

    fn table(rows: Option<u64>) -> Table {
        let stats = |distinct, min, max| Some(ColumnStats { distinct, nulls: 0, min: Value::Int(min), max: Value::Int(max), histogram: Vec::new() });
        Table {
            name: "t".into(),
            root: 2,
            columns: vec![Column { name: "id".into(), kind: Kind::Integer }, Column { name: "v".into(), kind: Kind::Integer }, Column { name: "s".into(), kind: Kind::Text }],
            primary_key: 0,
            rows,
            stats: if rows.is_some() { vec![stats(10000, 1, 10000), stats(100, 0, 999), None] } else { vec![None, None, None] },
        }
    }

    fn catalog() -> Catalog {
        let mut catalog = Catalog::default();
        catalog.indexes.insert("by_v".into(), Index { name: "by_v".into(), table: "t".into(), column: 1, root: 3 });
        catalog
    }

    fn compare_slot(op: &'static str, slot: usize, value: i64) -> Expr {
        Expr::Binary(op, Box::new(Expr::Slot(slot)), Box::new(Expr::Literal(Value::Int(value))))
    }

    #[test]
    fn bounds_combine_and_flip() {
        let conditions = vec![
            compare_slot(">", 1, 5),
            compare_slot(">=", 1, 5),
            compare_slot("<=", 1, 90),
            Expr::Binary(">", Box::new(Expr::Literal(Value::Int(50))), Box::new(Expr::Slot(1))),
            compare_slot("=", 2, 1),
        ];
        let bounds = bounds_for(&conditions, 1, Kind::Integer);
        assert_eq!(bounds.low, Some((Value::Int(5), false)));
        assert_eq!(bounds.high, Some((Value::Int(50), false)));
        assert!(bounds.equal.is_none());
    }

    #[test]
    fn a_literal_of_the_wrong_type_gives_no_bound() {
        let text = Expr::Binary("=", Box::new(Expr::Slot(1)), Box::new(Expr::Literal(Value::Text("5".into()))));
        assert!(bounds_for(&[text], 1, Kind::Integer).is_empty());
        let real = Expr::Binary("<", Box::new(Expr::Slot(1)), Box::new(Expr::Literal(Value::Real(2.5))));
        assert!(bounds_for(&[real], 1, Kind::Integer).is_empty(), "v < 2.5 on an integer column is left to the filter");
    }

    #[test]
    fn selectivity_uses_statistics() {
        let t = table(Some(10000));
        let settings = Settings::default();
        let equal = Bounds { equal: Some(Value::Int(7)), ..Bounds::default() };
        assert!((selectivity(&t, 1, &equal, &settings) - 0.01).abs() < 1e-12);
        let range = Bounds { low: Some((Value::Int(0), true)), high: Some((Value::Int(99), true)), ..Bounds::default() };
        assert!((selectivity(&t, 1, &range, &settings) - 99.0 / 999.0).abs() < 1e-12);
        assert!((selectivity(&t, 0, &equal, &settings) - 1e-4).abs() < 1e-12);
    }

    #[test]
    fn narrow_ranges_use_the_index_and_wide_ones_scan() {
        let (t, c, settings) = (table(Some(10000)), catalog(), Settings { lookup_cost: 4.0, ..Settings::default() });
        let narrow = choose_access(&c, &t, &[compare_slot("<", 1, 50)], 0, &settings);
        assert!(matches!(narrow.access, Access::Index { .. }), "{}", narrow.description);
        let wide = choose_access(&c, &t, &[compare_slot("<", 1, 600)], 0, &settings);
        assert!(matches!(wide.access, Access::Scan), "{}", wide.description);
        let point = choose_access(&c, &t, &[compare_slot("=", 0, 77)], 0, &settings);
        assert!(matches!(point.access, Access::PrimaryKey(_)));
        assert!(point.description.contains("id = 77"));
    }

    #[test]
    fn modes_force_the_choice() {
        let (t, c) = (table(Some(10000)), catalog());
        let wide = [compare_slot("<", 1, 600)];
        let forced = choose_access(&c, &t, &wide, 0, &Settings { mode: Mode::Index, ..Settings::default() });
        assert!(matches!(forced.access, Access::Index { .. }));
        let narrow = [compare_slot("=", 1, 5)];
        let scan = choose_access(&c, &t, &narrow, 0, &Settings { mode: Mode::Scan, ..Settings::default() });
        assert!(matches!(scan.access, Access::Scan));
    }

    #[test]
    fn a_histogram_sees_skew_that_minimum_and_maximum_cannot() {
        // Half of the values are 0, the rest spread up to 1000.
        let mut t = table(Some(10000));
        let boundaries: Vec<f64> = (0..=16).map(|i| if i <= 8 { 0.0 } else { (i - 8) as f64 * 125.0 }).collect();
        t.stats[1].as_mut().unwrap().histogram = boundaries;
        t.stats[1].as_mut().unwrap().max = Value::Int(1000);
        let below_one = Bounds { high: Some((Value::Int(1), false)), ..Bounds::default() };
        let with = selectivity(&t, 1, &below_one, &Settings::default());
        let without = selectivity(&t, 1, &below_one, &Settings { histograms: false, ..Settings::default() });
        assert!((with - 0.5).abs() < 0.01, "the histogram says half the rows: {with}");
        assert!(without < 0.002, "evenly spread values would mean one in a thousand: {without}");
        let s = t.stats[1].as_ref().unwrap();
        assert_eq!(s.fraction_below(-5.0), Some(0.0));
        assert_eq!(s.fraction_below(2000.0), Some(1.0));
        assert!((s.fraction_below(562.5).unwrap() - 0.78125).abs() < 1e-9);
    }

    #[test]
    fn the_crossover_follows_the_lookup_cost() {
        // An index is chosen while matched rows x lookup cost is below the table's row count.
        let (t, c) = (table(Some(10000)), catalog());
        for (lookup_cost, limit, expect_index) in [(4.0, 200, true), (4.0, 300, false), (10.0, 90, true), (10.0, 120, false)] {
            let plan = choose_access(&c, &t, &[compare_slot("<", 1, limit)], 0, &Settings { lookup_cost, ..Settings::default() });
            assert_eq!(matches!(plan.access, Access::Index { .. }), expect_index, "lookup cost {lookup_cost}, v < {limit}: {}", plan.description);
        }
    }

    #[test]
    fn without_statistics_the_description_says_so() {
        let plan = choose_access(&catalog(), &table(None), &[compare_slot("=", 1, 5)], 0, &Settings::default());
        assert!(plan.description.contains("no statistics"));
    }
}
