//! Evaluating expressions with SQL's three-valued logic, and the aggregate functions.
use std::cmp::Ordering;

use crate::sql::Expr;
use crate::value::{compare, Value};

pub const AGGREGATES: [&str; 5] = ["COUNT", "SUM", "AVG", "MIN", "MAX"];

fn boolean(b: Option<bool>) -> Value {
    b.map_or(Value::Null, |b| Value::Int(b as i64))
}

fn arithmetic(op: &str, a: &Value, b: &Value) -> Result<Value, String> {
    match (a, b) {
        (Value::Null, _) | (_, Value::Null) => Ok(Value::Null),
        (Value::Text(_), _) | (_, Value::Text(_)) => Err(format!("cannot apply {op} to text")),
        (Value::Int(x), Value::Int(y)) => {
            let result = match op {
                "+" => x.checked_add(*y),
                "-" => x.checked_sub(*y),
                "*" => x.checked_mul(*y),
                // Division by zero is NULL, as in SQLite; integer division truncates towards zero.
                "/" => return Ok(if *y == 0 { Value::Null } else { Value::Int(x.wrapping_div(*y)) }),
                _ => return Ok(if *y == 0 { Value::Null } else { Value::Int(x.wrapping_rem(*y)) }),
            };
            result.map(Value::Int).ok_or_else(|| "integer overflow".to_string())
        }
        _ => {
            let (x, y) = (a.as_f64().unwrap(), b.as_f64().unwrap());
            Ok(match op {
                "+" => Value::Real(x + y),
                "-" => Value::Real(x - y),
                "*" => Value::Real(x * y),
                "/" if y == 0.0 => Value::Null,
                "/" => Value::Real(x / y),
                _ if y == 0.0 => Value::Null,
                _ => Value::Real(x % y),
            })
        }
    }
}

/// Evaluates a bound expression against a row; `aggregates` holds the finished aggregates of the row's group.
pub fn eval(expr: &Expr, row: &[Value], aggregates: &[Value]) -> Result<Value, String> {
    Ok(match expr {
        Expr::Literal(v) => v.clone(),
        Expr::Slot(i) => row[*i].clone(),
        Expr::Aggregate(i) => aggregates[*i].clone(),
        Expr::Column { name, .. } => return Err(format!("unbound column {name}")),
        Expr::Unary("NOT", inner) => boolean(eval(inner, row, aggregates)?.truth().map(|b| !b)),
        Expr::Unary(_, inner) => arithmetic("-", &Value::Int(0), &eval(inner, row, aggregates)?)?,
        Expr::Binary("AND", left, right) => {
            // false AND anything is false, even when the other side is unknown.
            let l = eval(left, row, aggregates)?.truth();
            if l == Some(false) {
                return Ok(Value::Int(0));
            }
            match (l, eval(right, row, aggregates)?.truth()) {
                (None, Some(false)) if crate::pager::sql_defect("and-null") => Value::Null,
                (_, Some(false)) => Value::Int(0),
                (Some(true), Some(true)) => Value::Int(1),
                _ => Value::Null,
            }
        }
        Expr::Binary("OR", left, right) => {
            let l = eval(left, row, aggregates)?.truth();
            if l == Some(true) {
                return Ok(Value::Int(1));
            }
            match (l, eval(right, row, aggregates)?.truth()) {
                (_, Some(true)) => Value::Int(1),
                (Some(false), Some(false)) => Value::Int(0),
                _ => Value::Null,
            }
        }
        Expr::Binary(op @ ("=" | "!=" | "<" | "<=" | ">" | ">="), left, right) => {
            let (l, r) = (eval(left, row, aggregates)?, eval(right, row, aggregates)?);
            if l == Value::Null || r == Value::Null {
                return Ok(Value::Null);
            }
            let order = compare(&l, &r);
            boolean(Some(match *op {
                "=" => order == Ordering::Equal,
                "!=" => order != Ordering::Equal,
                "<" => order == Ordering::Less,
                "<=" => order != Ordering::Greater,
                ">" => order == Ordering::Greater,
                _ => order != Ordering::Less,
            }))
        }
        Expr::Binary(op, left, right) => arithmetic(op, &eval(left, row, aggregates)?, &eval(right, row, aggregates)?)?,
        Expr::IsNull(inner, negated) => Value::Int(((eval(inner, row, aggregates)? == Value::Null) != *negated) as i64),
        Expr::Between(value, low, high, negated) => {
            let (v, l, h) = (eval(value, row, aggregates)?, eval(low, row, aggregates)?, eval(high, row, aggregates)?);
            let above = (v != Value::Null && l != Value::Null).then(|| compare(&v, &l) != Ordering::Less);
            let below = (v != Value::Null && h != Value::Null).then(|| compare(&v, &h) != Ordering::Greater);
            let inside = match (above, below) {
                (Some(false), _) | (_, Some(false)) => Some(false),
                (Some(true), Some(true)) => Some(true),
                _ => None,
            };
            boolean(inside.map(|b| b != *negated))
        }
        Expr::InList(value, list, negated) => {
            let v = eval(value, row, aggregates)?;
            if v == Value::Null {
                return Ok(Value::Null);
            }
            let mut unknown = false;
            for item in list {
                let item = eval(item, row, aggregates)?;
                if item == Value::Null {
                    unknown = true;
                } else if compare(&v, &item) == Ordering::Equal {
                    return Ok(Value::Int(!*negated as i64));
                }
            }
            if unknown {
                Value::Null
            } else {
                Value::Int(*negated as i64)
            }
        }
        Expr::Call { name, args, .. } => {
            let values: Vec<Value> = args.iter().map(|a| eval(a, row, aggregates)).collect::<Result<_, _>>()?;
            match (name.as_str(), values.as_slice()) {
                ("ABS", [Value::Int(i)]) => Value::Int(i.checked_abs().ok_or("integer overflow")?),
                ("ABS", [Value::Real(r)]) => Value::Real(r.abs()),
                ("LENGTH", [Value::Text(s)]) => Value::Int(s.chars().count() as i64),
                ("UPPER", [Value::Text(s)]) => Value::Text(s.to_ascii_uppercase()),
                ("LOWER", [Value::Text(s)]) => Value::Text(s.to_ascii_lowercase()),
                ("ABS" | "LENGTH" | "UPPER" | "LOWER", [Value::Null]) => Value::Null,
                ("COALESCE", list) if !list.is_empty() => list.iter().find(|v| **v != Value::Null).cloned().unwrap_or(Value::Null),
                (name, _) if AGGREGATES.contains(&name) => return Err(format!("{name} cannot be used here")),
                (name, list) => return Err(format!("no function {name} with {} argument(s) of these types", list.len())),
            }
        }
    })
}

/// Whether a WHERE condition accepts a row: only a true result does, unknown does not.
pub fn accepts(condition: &Expr, row: &[Value]) -> Result<bool, String> {
    Ok(eval(condition, row, &[])?.truth() == Some(true))
}

#[derive(Clone, Debug)]
pub struct AggregateSpec {
    pub name: String,
    pub argument: Option<Expr>, // None for COUNT(*)
}

#[derive(Clone, Debug)]
pub struct AggregateState {
    count: u64,
    int_sum: i64,
    real_sum: f64,
    saw_real: bool,
    overflow: bool,
    best: Value,
}

impl AggregateState {
    pub fn new() -> AggregateState {
        AggregateState { count: 0, int_sum: 0, real_sum: 0.0, saw_real: false, overflow: false, best: Value::Null }
    }

    pub fn add(&mut self, spec: &AggregateSpec, row: &[Value]) -> Result<(), String> {
        let value = match &spec.argument {
            None => {
                self.count += 1;
                return Ok(());
            }
            Some(argument) => eval(argument, row, &[])?,
        };
        if value == Value::Null {
            return Ok(()); // every aggregate ignores NULL
        }
        self.count += 1;
        match spec.name.as_str() {
            "SUM" | "AVG" => match value {
                Value::Int(i) => {
                    let (sum, overflowed) = self.int_sum.overflowing_add(i);
                    self.int_sum = sum;
                    self.overflow |= overflowed;
                    self.real_sum += i as f64;
                }
                Value::Real(r) => {
                    self.saw_real = true;
                    self.real_sum += r;
                }
                _ => return Err(format!("{} of text", spec.name)),
            },
            "MIN" if self.best == Value::Null || compare(&value, &self.best) == Ordering::Less => self.best = value,
            "MAX" if self.best == Value::Null || compare(&value, &self.best) == Ordering::Greater => self.best = value,
            _ => {}
        }
        Ok(())
    }

    pub fn finish(&self, spec: &AggregateSpec) -> Result<Value, String> {
        Ok(match spec.name.as_str() {
            "COUNT" => Value::Int(self.count as i64),
            _ if self.count == 0 => Value::Null,
            "SUM" if self.saw_real => Value::Real(self.real_sum),
            "SUM" if self.overflow => return Err("integer overflow".to_string()),
            "SUM" => Value::Int(self.int_sum),
            "AVG" => Value::Real(self.real_sum / self.count as f64),
            _ => self.best.clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sql::{parse, Statement};

    /// Evaluates a constant expression, such as `1 + 2`.
    fn constant(text: &str) -> Value {
        match parse(&format!("SELECT {text}")).unwrap() {
            Statement::Select(s) => eval(s.items[0].expr.as_ref().unwrap(), &[], &[]).unwrap(),
            _ => unreachable!(),
        }
    }

    #[test]
    fn arithmetic_follows_sqlite() {
        assert_eq!(constant("7 / 2"), Value::Int(3));
        assert_eq!(constant("-7 / 2"), Value::Int(-3));
        assert_eq!(constant("-7 % 3"), Value::Int(-1));
        assert_eq!(constant("7 / 2.0"), Value::Real(3.5));
        assert_eq!(constant("1 / 0"), Value::Null);
        assert_eq!(constant("1 % 0"), Value::Null);
        assert_eq!(constant("1.5 / 0"), Value::Null);
        assert_eq!(constant("2 + NULL"), Value::Null);
        assert_eq!(constant("-(2 + 3) * 2"), Value::Int(-10));
    }

    #[test]
    fn three_valued_logic() {
        for (text, expected) in [
            ("NULL AND 0", Value::Int(0)),
            ("0 AND NULL", Value::Int(0)),
            ("NULL AND 1", Value::Null),
            ("NULL OR 1", Value::Int(1)),
            ("1 OR NULL", Value::Int(1)),
            ("NULL OR 0", Value::Null),
            ("NOT NULL", Value::Null),
            ("NULL = NULL", Value::Null),
            ("NULL IS NULL", Value::Int(1)),
            ("1 IS NOT NULL", Value::Int(1)),
            ("1 IN (2, NULL)", Value::Null),
            ("1 IN (1, NULL)", Value::Int(1)),
            ("1 NOT IN (2, 3)", Value::Int(1)),
            ("1 NOT IN (2, NULL)", Value::Null),
            ("NULL BETWEEN 1 AND 2", Value::Null),
            ("5 BETWEEN 1 AND NULL", Value::Null),
            ("0 BETWEEN 1 AND NULL", Value::Int(0)),
            ("2 NOT BETWEEN 1 AND 3", Value::Int(0)),
        ] {
            assert_eq!(constant(text), expected, "{text}");
        }
    }

    #[test]
    fn comparisons_across_types() {
        assert_eq!(constant("1 < 1.5"), Value::Int(1));
        assert_eq!(constant("2 = 2.0"), Value::Int(1));
        assert_eq!(constant("999 < 'a'"), Value::Int(1));
        assert_eq!(constant("'abc' < 'abd'"), Value::Int(1));
        assert_eq!(constant("'B' < 'a'"), Value::Int(1));
    }

    #[test]
    fn functions() {
        assert_eq!(constant("ABS(-3)"), Value::Int(3));
        assert_eq!(constant("LENGTH('héllo')"), Value::Int(5));
        assert_eq!(constant("UPPER('aBc')"), Value::Text("ABC".into()));
        assert_eq!(constant("COALESCE(NULL, NULL, 4, 5)"), Value::Int(4));
        assert_eq!(constant("ABS(NULL)"), Value::Null);
    }

    #[test]
    fn aggregates_ignore_null_and_empty_input_is_null() {
        let spec = |name: &str| AggregateSpec { name: name.to_string(), argument: Some(Expr::Slot(0)) };
        let rows = [vec![Value::Int(3)], vec![Value::Null], vec![Value::Int(-1)], vec![Value::Int(10)]];
        let run = |name: &str, rows: &[Vec<Value>]| {
            let mut state = AggregateState::new();
            for row in rows {
                state.add(&spec(name), row).unwrap();
            }
            state.finish(&spec(name)).unwrap()
        };
        assert_eq!(run("COUNT", &rows), Value::Int(3));
        assert_eq!(run("SUM", &rows), Value::Int(12));
        assert_eq!(run("AVG", &rows), Value::Real(4.0));
        assert_eq!(run("MIN", &rows), Value::Int(-1));
        assert_eq!(run("MAX", &rows), Value::Int(10));
        assert_eq!(run("SUM", &[]), Value::Null);
        assert_eq!(run("COUNT", &[]), Value::Int(0));
        assert_eq!(run("SUM", &[vec![Value::Int(1)], vec![Value::Real(0.5)]]), Value::Real(1.5));
    }
}
