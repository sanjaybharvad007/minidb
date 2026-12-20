//! Values, how rows are stored, and how values become index keys (docs/sql.md, "Values").
use std::cmp::Ordering;

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Null,
    Int(i64),
    Real(f64),
    Text(String),
}

impl Value {
    fn class(&self) -> u8 {
        match self {
            Value::Null => 0,
            Value::Int(_) | Value::Real(_) => 1,
            Value::Text(_) => 2,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Value::Int(i) => Some(*i as f64),
            Value::Real(r) => Some(*r),
            _ => None,
        }
    }

    /// SQL truth: NULL is unknown (None), zero is false.
    pub fn truth(&self) -> Option<bool> {
        match self {
            Value::Null => None,
            Value::Int(i) => Some(*i != 0),
            Value::Real(r) => Some(*r != 0.0),
            Value::Text(_) => Some(false),
        }
    }

    pub fn to_json(&self) -> String {
        match self {
            Value::Null => "null".to_string(),
            Value::Int(i) => i.to_string(),
            // Always with a fraction or exponent, so that a reader can tell 2.0 from 2.
            Value::Real(r) if r.is_finite() => format!("{r:?}"),
            Value::Real(_) => "null".to_string(),
            Value::Text(s) => json_string(s),
        }
    }
}

pub fn json_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The order used by ORDER BY, MIN, MAX and comparisons: NULL, then numbers by value, then text by bytes.
pub fn compare(a: &Value, b: &Value) -> Ordering {
    match (a, b) {
        (Value::Int(x), Value::Int(y)) => x.cmp(y),
        (Value::Text(x), Value::Text(y)) => x.as_bytes().cmp(y.as_bytes()),
        _ if a.class() != b.class() => a.class().cmp(&b.class()),
        (Value::Null, Value::Null) => Ordering::Equal,
        _ => a.as_f64().unwrap().partial_cmp(&b.as_f64().unwrap()).unwrap_or(Ordering::Equal),
    }
}

pub fn encode_row(row: &[Value]) -> Vec<u8> {
    let mut out = Vec::with_capacity(row.len() * 9);
    for value in row {
        match value {
            Value::Null => out.push(0),
            Value::Int(i) => {
                out.push(1);
                out.extend_from_slice(&i.to_le_bytes());
            }
            Value::Real(r) => {
                out.push(2);
                out.extend_from_slice(&r.to_le_bytes());
            }
            Value::Text(s) => {
                out.push(3);
                out.extend_from_slice(&(s.len() as u32).to_le_bytes());
                out.extend_from_slice(s.as_bytes());
            }
        }
    }
    out
}

pub fn decode_row(mut data: &[u8]) -> Vec<Value> {
    let mut row = Vec::new();
    while let Some((&tag, rest)) = data.split_first() {
        data = rest;
        match tag {
            1 => {
                row.push(Value::Int(i64::from_le_bytes(data[..8].try_into().unwrap())));
                data = &data[8..];
            }
            2 => {
                row.push(Value::Real(f64::from_le_bytes(data[..8].try_into().unwrap())));
                data = &data[8..];
            }
            3 => {
                let len = u32::from_le_bytes(data[..4].try_into().unwrap()) as usize;
                row.push(Value::Text(String::from_utf8_lossy(&data[4..4 + len]).into_owned()));
                data = &data[4 + len..];
            }
            _ => row.push(Value::Null),
        }
    }
    row
}

/// A table's key for a row id: eight bytes whose byte order is the numeric order.
pub fn rowid_key(id: i64) -> [u8; 8] {
    ((id as u64) ^ (1 << 63)).to_be_bytes()
}

pub fn rowid_from_key(key: &[u8]) -> i64 {
    (u64::from_be_bytes(key[key.len() - 8..].try_into().unwrap()) ^ (1 << 63)) as i64
}

/// Appends an encoding of `value` whose byte order is the order of `compare` within one type.
/// Integers and reals are encoded differently, so a column must hold one of them, which the engine enforces.
pub fn encode_key(value: &Value, out: &mut Vec<u8>) {
    match value {
        Value::Null => out.push(0x00),
        Value::Int(i) => {
            out.push(0x01);
            out.extend_from_slice(&rowid_key(*i));
        }
        Value::Real(r) => {
            out.push(0x02);
            let bits = if *r == 0.0 { 0 } else { r.to_bits() }; // -0.0 and 0.0 are the same value
            // Flip the sign bit of positives and every bit of negatives: then bigger floats are bigger bytes.
            let ordered = if bits >> 63 == 0 { bits ^ (1 << 63) } else { !bits };
            out.extend_from_slice(&ordered.to_be_bytes());
        }
        Value::Text(s) => {
            out.push(0x03);
            for &b in s.as_bytes() {
                out.push(b);
                if b == 0 {
                    out.push(0xFF);
                }
            }
            // A terminator below every continuation, so that "ab" sorts before "abc" whatever follows.
            out.extend_from_slice(&[0x00, 0x01]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_round_trip() {
        let row = vec![Value::Int(-7), Value::Null, Value::Real(2.5), Value::Text("héllo\0x".into()), Value::Int(i64::MAX)];
        assert_eq!(decode_row(&encode_row(&row)), row);
        assert!(decode_row(&[]).is_empty());
    }

    #[test]
    fn key_order_is_value_order() {
        let groups: Vec<Vec<Value>> = vec![
            [i64::MIN, -5, -1, 0, 1, 2, 300, i64::MAX].iter().map(|&i| Value::Int(i)).collect(),
            [f64::NEG_INFINITY, -1e9, -1.5, -0.0001, 0.0, 0.0001, 1.5, 1e300].iter().map(|&r| Value::Real(r)).collect(),
            ["", "\0", "\0a", "a", "a\0", "a\0b", "ab", "abc", "b", "é"].iter().map(|s| Value::Text(s.to_string())).collect(),
        ];
        for group in groups {
            for a in &group {
                for b in &group {
                    let (mut ka, mut kb) = (Vec::new(), Vec::new());
                    encode_key(a, &mut ka);
                    encode_key(b, &mut kb);
                    // A suffix after the value (the row id in an index) must not change the order.
                    ka.extend_from_slice(&[0xAA; 8]);
                    kb.extend_from_slice(&[0x00; 8]);
                    if compare(a, b) != Ordering::Equal {
                        assert_eq!(ka.cmp(&kb), compare(a, b), "{a:?} against {b:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn null_sorts_first_and_text_last() {
        let mut values = vec![Value::Text("a".into()), Value::Real(1.5), Value::Null, Value::Int(2), Value::Int(1)];
        values.sort_by(compare);
        assert_eq!(values, vec![Value::Null, Value::Int(1), Value::Real(1.5), Value::Int(2), Value::Text("a".into())]);
    }

    #[test]
    fn rowid_keys_order_negative_numbers() {
        let ids = [i64::MIN, -2, -1, 0, 1, i64::MAX];
        for pair in ids.windows(2) {
            assert!(rowid_key(pair[0]) < rowid_key(pair[1]));
            assert_eq!(rowid_from_key(&rowid_key(pair[0])), pair[0]);
        }
    }

    #[test]
    fn json_escapes() {
        assert_eq!(Value::Text("a\"b\\c\nd\u{1}".into()).to_json(), "\"a\\\"b\\\\c\\nd\\u0001\"");
        assert_eq!(Value::Real(2.0).to_json(), "2.0");
        assert_eq!(Value::Int(2).to_json(), "2");
    }
}
