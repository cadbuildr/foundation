//! The `.fdn` built-in functions, with CPython's `math` / builtins semantics
//! (domain errors, `floor` / `ceil` returning ints, `min` / `max` keeping the
//! first extreme). `radians` / `degrees` use CPython's constants.

use crate::ops;
use crate::rt::{Error, ErrorKind, R};
use crate::value::Value;

fn real(v: &Value, fname: &str) -> R<f64> {
    v.as_f64().ok_or_else(|| Error::type_error(format!("{fname}: must be real number, not {}", v.type_name())))
}

fn arity(args: &[Value], n: usize, fname: &str) -> R<()> {
    if args.len() != n {
        return Err(Error::type_error(format!("{fname} expected {n} argument(s), got {}", args.len())));
    }
    Ok(())
}

/// CPython `math_1`: NaN from a non-NaN argument is a domain error, inf from a
/// finite one an overflow (or a domain error when the function cannot overflow).
fn math_1(args: &[Value], fname: &str, fun: fn(f64) -> f64, can_overflow: bool) -> R<Value> {
    arity(args, 1, fname)?;
    let x = real(&args[0], fname)?;
    let r = fun(x);
    if r.is_nan() && !x.is_nan() {
        return Err(Error::value("math domain error"));
    }
    if r.is_infinite() && x.is_finite() {
        return Err(if can_overflow {
            Error::new(ErrorKind::Overflow, "math range error")
        } else {
            Error::value("math domain error")
        });
    }
    Ok(Value::Float(r))
}

pub fn cos(a: &[Value]) -> R<Value> {
    math_1(a, "cos", f64::cos, false)
}
pub fn sin(a: &[Value]) -> R<Value> {
    math_1(a, "sin", f64::sin, false)
}
pub fn tan(a: &[Value]) -> R<Value> {
    math_1(a, "tan", f64::tan, false)
}
pub fn acos(a: &[Value]) -> R<Value> {
    math_1(a, "acos", f64::acos, false)
}
pub fn asin(a: &[Value]) -> R<Value> {
    math_1(a, "asin", f64::asin, false)
}
pub fn atan(a: &[Value]) -> R<Value> {
    math_1(a, "atan", f64::atan, false)
}
pub fn sqrt(a: &[Value]) -> R<Value> {
    math_1(a, "sqrt", f64::sqrt, false)
}

pub fn atan2(a: &[Value]) -> R<Value> {
    arity(a, 2, "atan2")?;
    let (y, x) = (real(&a[0], "atan2")?, real(&a[1], "atan2")?);
    let r = y.atan2(x);
    if r.is_nan() && !y.is_nan() && !x.is_nan() {
        return Err(Error::value("math domain error"));
    }
    Ok(Value::Float(r))
}

/// `math.radians`: `x * (pi / 180.0)`.
pub fn radians(a: &[Value]) -> R<Value> {
    arity(a, 1, "radians")?;
    const DEG_TO_RAD: f64 = std::f64::consts::PI / 180.0;
    Ok(Value::Float(real(&a[0], "radians")? * DEG_TO_RAD))
}

/// `math.degrees`: `x * (180.0 / pi)`.
pub fn degrees(a: &[Value]) -> R<Value> {
    arity(a, 1, "degrees")?;
    const RAD_TO_DEG: f64 = 180.0 / std::f64::consts::PI;
    Ok(Value::Float(real(&a[0], "degrees")? * RAD_TO_DEG))
}

/// float → int the way `PyLong_FromDouble` does (errors for inf / nan).
fn float_to_int(f: f64) -> R<Value> {
    if f.is_nan() {
        return Err(Error::value("cannot convert float NaN to integer"));
    }
    if f.is_infinite() {
        return Err(Error::new(ErrorKind::Overflow, "cannot convert float infinity to integer"));
    }
    if f.abs() >= 9.2e18 {
        return Err(Error::unsupported("integer beyond 64 bits"));
    }
    Ok(Value::Int(f as i64))
}

pub fn floor(a: &[Value]) -> R<Value> {
    arity(a, 1, "floor")?;
    match &a[0] {
        Value::Int(i) => Ok(Value::Int(*i)),
        Value::Bool(b) => Ok(Value::Int(*b as i64)),
        v => float_to_int(real(v, "floor")?.floor()),
    }
}

pub fn ceil(a: &[Value]) -> R<Value> {
    arity(a, 1, "ceil")?;
    match &a[0] {
        Value::Int(i) => Ok(Value::Int(*i)),
        Value::Bool(b) => Ok(Value::Int(*b as i64)),
        v => float_to_int(real(v, "ceil")?.ceil()),
    }
}

pub fn abs(a: &[Value]) -> R<Value> {
    arity(a, 1, "abs")?;
    match &a[0] {
        Value::Int(i) => i.checked_abs().map(Value::Int).ok_or_else(|| Error::unsupported("integer overflow")),
        Value::Bool(b) => Ok(Value::Int(*b as i64)),
        Value::Float(f) => Ok(Value::Float(f.abs())),
        v => Err(Error::type_error(format!("bad operand type for abs(): '{}'", v.type_name()))),
    }
}

fn extreme(a: &[Value], fname: &str, better: fn(&Value, &Value) -> R<bool>) -> R<Value> {
    let items: Vec<Value> = match a {
        [] => return Err(Error::type_error(format!("{fname} expected at least 1 argument, got 0"))),
        [Value::List(l)] => l.items(),
        [one] => return Err(Error::type_error(format!("'{}' object is not iterable", one.type_name()))),
        many => many.to_vec(),
    };
    let mut it = items.into_iter();
    let mut best = it.next().ok_or_else(|| Error::value(format!("{fname}() iterable argument is empty")))?;
    for x in it {
        if better(&x, &best)? {
            best = x;
        }
    }
    Ok(best)
}

pub fn min(a: &[Value]) -> R<Value> {
    extreme(a, "min", ops::lt)
}

pub fn max(a: &[Value]) -> R<Value> {
    extreme(a, "max", ops::gt)
}

/// `int(x)`.
pub fn int(a: &[Value]) -> R<Value> {
    arity(a, 1, "int")?;
    match &a[0] {
        Value::Int(i) => Ok(Value::Int(*i)),
        Value::Bool(b) => Ok(Value::Int(*b as i64)),
        Value::Float(f) => float_to_int(f.trunc()),
        Value::Str(s) => {
            let t: String = s.trim().chars().filter(|c| *c != '_').collect();
            t.parse::<i64>()
                .map(Value::Int)
                .map_err(|_| Error::value(format!("invalid literal for int() with base 10: '{s}'")))
        }
        v => Err(Error::type_error(format!("int() argument must be a string or a real number, not '{}'", v.type_name()))),
    }
}

/// Python `float(str)`.
pub fn parse_py_float(s: &str) -> Option<f64> {
    let t = s.trim();
    let lower = t.to_ascii_lowercase();
    let (sign, body) = match lower.strip_prefix('-') {
        Some(b) => (-1.0, b),
        None => (1.0, lower.strip_prefix('+').unwrap_or(&lower)),
    };
    match body {
        "inf" | "infinity" => return Some(sign * f64::INFINITY),
        "nan" => return Some(f64::NAN),
        _ => {}
    }
    let ok = !t.is_empty()
        && t.chars().all(|c| c.is_ascii_digit() || matches!(c, '.' | 'e' | 'E' | '+' | '-' | '_'))
        && t.chars().any(|c| c.is_ascii_digit());
    if !ok {
        return None;
    }
    t.replace('_', "").parse::<f64>().ok()
}

/// `float(x)`.
pub fn float(a: &[Value]) -> R<Value> {
    arity(a, 1, "float")?;
    match &a[0] {
        Value::Str(s) => parse_py_float(s)
            .map(Value::Float)
            .ok_or_else(|| Error::value(format!("could not convert string to float: '{s}'"))),
        v => Ok(Value::Float(real(v, "float")?)),
    }
}

pub fn len(a: &[Value]) -> R<Value> {
    arity(a, 1, "len")?;
    match &a[0] {
        Value::List(l) => Ok(Value::Int(l.len() as i64)),
        Value::Str(s) => Ok(Value::Int(s.chars().count() as i64)),
        Value::Dict(d) => Ok(Value::Int(d.0.len() as i64)),
        v => Err(Error::type_error(format!("object of type '{}' has no len()", v.type_name()))),
    }
}

/// `str(x)` for scalars.
pub fn py_str(v: &Value) -> R<Value> {
    Ok(Value::str(&match v {
        Value::None => "None".to_string(),
        Value::Bool(b) => if *b { "True" } else { "False" }.to_string(),
        Value::Int(i) => i.to_string(),
        Value::Float(f) => crate::json::py_float_repr(*f),
        Value::Str(s) => s.to_string(),
        Value::Enum(e, i) => format!("{}.{}", crate::schema::enum_info(*e).name, Value::enum_text(*e, *i)),
        other => return Err(Error::type_error(format!("cannot convert {} to str", other.type_name()))),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fl(v: R<Value>) -> f64 {
        match v.unwrap() {
            Value::Float(f) => f,
            Value::Int(i) => i as f64,
            _ => panic!(),
        }
    }

    #[test]
    fn math_semantics() {
        assert!(sqrt(&[Value::Float(-1.0)]).is_err());
        assert!(acos(&[Value::Float(2.0)]).is_err());
        assert!(cos(&[Value::Float(f64::INFINITY)]).is_err());
        assert!(matches!(floor(&[Value::Float(-1.5)]).unwrap(), Value::Int(-2)));
        assert!(matches!(int(&[Value::Float(-1.9)]).unwrap(), Value::Int(-1)));
        assert_eq!(fl(radians(&[Value::Int(180)])), std::f64::consts::PI);
        assert_eq!(fl(min(&[Value::Int(3), Value::Float(1.5), Value::Int(2)])), 1.5);
        assert!(matches!(max(&[Value::Int(1), Value::Float(1.0)]).unwrap(), Value::Int(1)));
    }
}
