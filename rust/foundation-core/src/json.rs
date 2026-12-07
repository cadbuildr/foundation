//! `json.dumps(value, sort_keys=True)` exactly as CPython writes it: separators
//! `", "` / `": "`, `ensure_ascii=True` escaping, floats as `float.__repr__`,
//! `NaN` / `Infinity`. Node ids are the SHA-256 of this text, so it must match
//! byte for byte.

use std::fmt::Write;
use std::sync::Arc;

use crate::rt::{Error, R};
use crate::schema::EnumId;
use crate::value::{HostObj, Value};

/// A JSON-able tree (DAG params / deps).
#[derive(Clone, Debug)]
pub enum Json {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(Arc<str>),
    /// A `str` enum member: written as its value.
    Enum(EnumId, u16),
    List(Vec<Json>),
    Dict(Vec<(Arc<str>, Json)>),
    /// A host object: not JSON-serializable (json.dumps raises TypeError).
    Host(HostObj),
}

/// The digits and decimal-point position of the shortest repr that round-trips:
/// `x == 0.d1d2…dn × 10^decpt`.
fn shortest_digits(x: f64) -> (String, i32) {
    // `{:e}` prints the shortest round-trip digits in scientific form, e.g. "1.2345e6".
    let s = format!("{:e}", x.abs());
    let (mant, exp) = s.split_once('e').expect("exponent");
    let exp: i32 = exp.parse().expect("exponent value");
    let digits: String = mant.chars().filter(|c| *c != '.').collect();
    (digits, exp + 1)
}

/// `repr(float)` (CPython `float_repr_style == 'short'`).
pub fn py_float_repr(x: f64) -> String {
    if x.is_nan() {
        return "nan".into();
    }
    if x.is_infinite() {
        return if x > 0.0 { "inf".into() } else { "-inf".into() };
    }
    let mut out = String::new();
    if x.is_sign_negative() {
        out.push('-');
    }
    if x == 0.0 {
        out.push_str("0.0");
        return out;
    }
    let (digits, decpt) = shortest_digits(x);
    let n = digits.len() as i32;
    if decpt <= -4 || decpt > 16 {
        // Exponent notation: d[.ddd]e±XX
        out.push_str(&digits[..1]);
        if n > 1 {
            out.push('.');
            out.push_str(&digits[1..]);
        }
        let e = decpt - 1;
        let _ = write!(out, "e{}{:02}", if e < 0 { '-' } else { '+' }, e.abs());
    } else if decpt <= 0 {
        out.push_str("0.");
        for _ in 0..(-decpt) {
            out.push('0');
        }
        out.push_str(&digits);
    } else if decpt >= n {
        out.push_str(&digits);
        for _ in 0..(decpt - n) {
            out.push('0');
        }
        out.push_str(".0");
    } else {
        out.push_str(&digits[..decpt as usize]);
        out.push('.');
        out.push_str(&digits[decpt as usize..]);
    }
    out
}

/// A float as `json.dumps` writes it.
pub fn json_float(x: f64) -> String {
    if x.is_nan() {
        "NaN".into()
    } else if x.is_infinite() {
        if x > 0.0 { "Infinity".into() } else { "-Infinity".into() }
    } else {
        py_float_repr(x)
    }
}

/// A string as `json.dumps(..., ensure_ascii=True)` writes it, quotes included.
pub fn json_str(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            ' '..='~' => out.push(ch),
            _ => {
                let mut buf = [0u16; 2];
                for unit in ch.encode_utf16(&mut buf) {
                    let _ = write!(out, "\\u{:04x}", unit);
                }
            }
        }
    }
    out.push('"');
}

fn write_json(out: &mut String, v: &Json) -> R<()> {
    match v {
        Json::Null => out.push_str("null"),
        Json::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Json::Int(i) => {
            let _ = write!(out, "{i}");
        }
        Json::Float(f) => out.push_str(&json_float(*f)),
        Json::Str(s) => json_str(out, s),
        Json::Enum(e, i) => json_str(out, Value::enum_text(*e, *i)),
        Json::List(items) => {
            out.push('[');
            for (i, x) in items.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                write_json(out, x)?;
            }
            out.push(']');
        }
        Json::Dict(entries) => write_dict(out, entries.iter().map(|(k, v)| (&**k, v)))?,
        Json::Host(_) => return Err(Error::type_error("Object of type object is not JSON serializable")),
    }
    Ok(())
}

/// A dict with sorted keys (`sort_keys=True`).
pub fn write_dict<'a>(out: &mut String, entries: impl Iterator<Item = (&'a str, &'a Json)>) -> R<()> {
    let mut sorted: Vec<(&str, &Json)> = entries.collect();
    sorted.sort_by(|a, b| a.0.cmp(b.0));
    out.push('{');
    for (i, (k, v)) in sorted.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        json_str(out, k);
        out.push_str(": ");
        write_json(out, v)?;
    }
    out.push('}');
    Ok(())
}

/// `json.dumps(v, sort_keys=True)`.
pub fn dumps(v: &Json) -> R<String> {
    let mut out = String::new();
    write_json(&mut out, v)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn float_repr_matches_python() {
        let cases: &[(f64, &str)] = &[
            (0.0, "0.0"),
            (-0.0, "-0.0"),
            (1.0, "1.0"),
            (0.1, "0.1"),
            (1.5, "1.5"),
            (100.0, "100.0"),
            (34.9, "34.9"),
            (0.1 + 0.2, "0.30000000000000004"),
            (1e16, "1e+16"),
            (1e15, "1000000000000000.0"),
            (9999999999999998.0, "9999999999999998.0"),
            (123456789012345678.0, "1.2345678901234568e+17"),
            (0.0001, "0.0001"),
            (0.00012345, "0.00012345"),
            (1e-5, "1e-05"),
            (1.5e-7, "1.5e-07"),
            (5e-324, "5e-324"),
            (1.7976931348623157e308, "1.7976931348623157e+308"),
            (-2.5e100, "-2.5e+100"),
            (std::f64::consts::PI, "3.141592653589793"),
            (2.0 / 3.0, "0.6666666666666666"),
            (1e22, "1e+22"),
            (12.7 * 3.0, "38.099999999999994"),
        ];
        for (x, want) in cases {
            assert_eq!(py_float_repr(*x), *want, "repr({x:e})");
        }
        assert_eq!(json_float(f64::NAN), "NaN");
        assert_eq!(json_float(f64::INFINITY), "Infinity");
        assert_eq!(json_float(f64::NEG_INFINITY), "-Infinity");
    }

    #[test]
    fn strings_escape_like_ensure_ascii() {
        let mut s = String::new();
        json_str(&mut s, "a\"b\\c\nd\te\u{8}\u{c}\r\u{1}\u{7f}é€😀 ~");
        assert_eq!(s, r#""a\"b\\c\nd\te\b\f\r\u0001\u007f\u00e9\u20ac\ud83d\ude00 ~""#);
    }

    #[test]
    fn dicts_sort_keys_and_use_python_separators() {
        let v = Json::Dict(vec![
            ("type".into(), Json::Int(3)),
            ("params".into(), Json::Dict(vec![("value".into(), Json::Float(2.0)), ("a".into(), Json::List(vec![Json::Null, Json::Bool(true)]))])),
            ("deps".into(), Json::Dict(vec![])),
        ]);
        assert_eq!(dumps(&v).unwrap(), r#"{"deps": {}, "params": {"a": [null, true], "value": 2.0}, "type": 3}"#);
    }
}
