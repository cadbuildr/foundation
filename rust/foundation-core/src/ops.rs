//! Python operators on `Value`: arithmetic (`/` true division, floored `%`),
//! comparisons (exact int/float), truthiness and `==` (pydantic models compare
//! field by field).

use std::cmp::Ordering;

use crate::rt::{self, Ctx, Error, ErrorKind, R};
use crate::value::Value;

pub fn truthy(v: &Value) -> R<bool> {
    Ok(match v {
        Value::None => false,
        Value::Bool(b) => *b,
        Value::Int(i) => *i != 0,
        Value::Float(f) => *f != 0.0,
        Value::Str(s) => !s.is_empty(),
        Value::Enum(e, i) => !Value::enum_text(*e, *i).is_empty(),
        Value::List(l) => !l.is_empty(),
        Value::Dict(d) => !d.0.is_empty(),
        Value::Node(_) | Value::Host(_) => true,
    })
}

enum Num {
    I(i64),
    F(f64),
}

fn num(v: &Value) -> Option<Num> {
    match v {
        Value::Bool(b) => Some(Num::I(*b as i64)),
        Value::Int(i) => Some(Num::I(*i)),
        Value::Float(f) => Some(Num::F(*f)),
        _ => None,
    }
}

fn unsupported(op: &str, a: &Value, b: &Value) -> Error {
    Error::type_error(format!("unsupported operand type(s) for {op}: '{}' and '{}'", a.type_name(), b.type_name()))
}

fn overflow() -> Error {
    // Python ints are unbounded; past i64 the Rust runtime gives up.
    Error::unsupported("integer overflow (Python int beyond 64 bits)")
}

fn arith(op: &str, a: &Value, b: &Value, i: fn(i64, i64) -> Option<i64>, f: fn(f64, f64) -> f64) -> R<Value> {
    match (num(a), num(b)) {
        (Some(Num::I(x)), Some(Num::I(y))) => i(x, y).map(Value::Int).ok_or_else(overflow),
        (Some(x), Some(y)) => Ok(Value::Float(f(as_f(x), as_f(y)))),
        _ => Err(unsupported(op, a, b)),
    }
}

fn as_f(n: Num) -> f64 {
    match n {
        Num::I(i) => i as f64,
        Num::F(f) => f,
    }
}

pub fn add(a: &Value, b: &Value) -> R<Value> {
    match (a, b) {
        (Value::Str(x), Value::Str(y)) => Ok(Value::str(&format!("{x}{y}"))),
        (Value::List(x), Value::List(y)) => {
            let mut v = x.items();
            v.extend(y.items());
            Ok(Value::list(v))
        }
        _ => arith("+", a, b, i64::checked_add, |x, y| x + y),
    }
}

pub fn sub(a: &Value, b: &Value) -> R<Value> {
    arith("-", a, b, i64::checked_sub, |x, y| x - y)
}

pub fn mul(a: &Value, b: &Value) -> R<Value> {
    arith("*", a, b, i64::checked_mul, |x, y| x * y)
}

/// True division: always a float.
pub fn div(a: &Value, b: &Value) -> R<Value> {
    match (num(a), num(b)) {
        (Some(x), Some(y)) => {
            let is_int = matches!((&x, &y), (Num::I(_), Num::I(_)));
            let (x, y) = (as_f(x), as_f(y));
            if y == 0.0 {
                let msg = if is_int { "division by zero" } else { "float division by zero" };
                return Err(Error::new(ErrorKind::ZeroDivision, msg));
            }
            Ok(Value::Float(x / y))
        }
        _ => Err(unsupported("/", a, b)),
    }
}

/// Python's floored modulo (`float_rem` / `long_rem`).
pub fn rem(a: &Value, b: &Value) -> R<Value> {
    match (num(a), num(b)) {
        (Some(Num::I(x)), Some(Num::I(y))) => {
            if y == 0 {
                return Err(Error::new(ErrorKind::ZeroDivision, "integer modulo by zero"));
            }
            let mut r = x.checked_rem(y).ok_or_else(overflow)?;
            if r != 0 && ((r < 0) != (y < 0)) {
                r += y;
            }
            Ok(Value::Int(r))
        }
        (Some(x), Some(y)) => {
            let (vx, wx) = (as_f(x), as_f(y));
            if wx == 0.0 {
                return Err(Error::new(ErrorKind::ZeroDivision, "float modulo"));
            }
            let mut m = vx % wx; // fmod
            if m != 0.0 {
                if (wx < 0.0) != (m < 0.0) {
                    m += wx;
                }
            } else {
                m = 0.0f64.copysign(wx);
            }
            Ok(Value::Float(m))
        }
        _ => Err(unsupported("%", a, b)),
    }
}

pub fn neg(a: &Value) -> R<Value> {
    match num(a) {
        Some(Num::I(i)) => i.checked_neg().map(Value::Int).ok_or_else(overflow),
        Some(Num::F(f)) => Ok(Value::Float(-f)),
        None => Err(Error::type_error(format!("bad operand type for unary -: '{}'", a.type_name()))),
    }
}

/// Exact comparison of an int with a float (Python compares the true values).
fn cmp_int_float(i: i64, f: f64) -> Option<Ordering> {
    if f.is_nan() {
        return None;
    }
    if f >= 9.223372036854775807e18 {
        return Some(Ordering::Less);
    }
    if f < -9.223372036854775808e18 {
        return Some(Ordering::Greater);
    }
    let t = f.trunc();
    match (i as i128).cmp(&(t as i128)) {
        Ordering::Equal => {
            let frac = f - t;
            Some(if frac > 0.0 {
                Ordering::Less
            } else if frac < 0.0 {
                Ordering::Greater
            } else {
                Ordering::Equal
            })
        }
        o => Some(o),
    }
}

fn cmp_num(a: &Num, b: &Num) -> Option<Ordering> {
    match (a, b) {
        (Num::I(x), Num::I(y)) => Some(x.cmp(y)),
        (Num::F(x), Num::F(y)) => x.partial_cmp(y),
        (Num::I(x), Num::F(y)) => cmp_int_float(*x, *y),
        (Num::F(x), Num::I(y)) => cmp_int_float(*y, *x).map(Ordering::reverse),
    }
}

fn text(v: &Value) -> Option<&str> {
    match v {
        Value::Str(s) => Some(s),
        Value::Enum(e, i) => Some(Value::enum_text(*e, *i)),
        _ => None,
    }
}

const MAX_DEPTH: u32 = 500;

/// `a == b`.
pub fn eq(ctx: &Ctx, a: &Value, b: &Value) -> R<bool> {
    eq_depth(ctx, a, b, 0)
}

pub fn ne(ctx: &Ctx, a: &Value, b: &Value) -> R<bool> {
    Ok(!eq(ctx, a, b)?)
}

/// `PyObject_RichCompareBool`: identity first (list / dict items).
fn same_or_eq(ctx: &Ctx, a: &Value, b: &Value, depth: u32) -> R<bool> {
    match (a, b) {
        (Value::Node(x), Value::Node(y)) if x.ptr() == y.ptr() => Ok(true),
        (Value::List(x), Value::List(y)) if x.ptr() == y.ptr() => Ok(true),
        (Value::Host(x), Value::Host(y)) if x.ptr() == y.ptr() => Ok(true),
        _ => eq_depth(ctx, a, b, depth),
    }
}

fn eq_depth(ctx: &Ctx, a: &Value, b: &Value, depth: u32) -> R<bool> {
    if depth > MAX_DEPTH {
        return Err(Error::new(ErrorKind::Recursion, "maximum recursion depth exceeded in comparison"));
    }
    if let (Some(x), Some(y)) = (num(a), num(b)) {
        return Ok(cmp_num(&x, &y) == Some(Ordering::Equal));
    }
    if let (Some(x), Some(y)) = (text(a), text(b)) {
        return Ok(x == y);
    }
    Ok(match (a, b) {
        (Value::None, Value::None) => true,
        (Value::List(x), Value::List(y)) => {
            if x.ptr() == y.ptr() {
                return Ok(true);
            }
            let (xs, ys) = (x.items(), y.items());
            if xs.len() != ys.len() {
                return Ok(false);
            }
            for (p, q) in xs.iter().zip(ys.iter()) {
                if !same_or_eq(ctx, p, q, depth + 1)? {
                    return Ok(false);
                }
            }
            true
        }
        (Value::Dict(x), Value::Dict(y)) => {
            if x.0.len() != y.0.len() {
                return Ok(false);
            }
            for (k, v) in x.0.iter() {
                match y.0.iter().find(|(k2, _)| k2 == k) {
                    Some((_, w)) => {
                        if !same_or_eq(ctx, v, w, depth + 1)? {
                            return Ok(false);
                        }
                    }
                    None => return Ok(false),
                }
            }
            true
        }
        (Value::Node(x), Value::Node(y)) => {
            // pydantic BaseModel.__eq__: same class, same field values.
            if x.ptr() == y.ptr() {
                return Ok(true);
            }
            if x.class_name() != y.class_name() || x.ty != y.ty {
                return Ok(false);
            }
            rt::ensure_loaded(ctx, x)?;
            rt::ensure_loaded(ctx, y)?;
            for f in 0..x.info().fields.len() {
                let (p, q) = (x.raw(f as u8), y.raw(f as u8));
                if !same_or_eq(ctx, &p, &q, depth + 1)? {
                    return Ok(false);
                }
            }
            // Fields declared by a host subclass (same class, so same names).
            let (xe, ye) = (x.extra(), y.extra());
            if xe.len() != ye.len() {
                return Ok(false);
            }
            for ((_, p), (_, q)) in xe.iter().zip(ye.iter()) {
                if !same_or_eq(ctx, p, q, depth + 1)? {
                    return Ok(false);
                }
            }
            true
        }
        (Value::Host(x), Value::Host(y)) => match ctx.host() {
            Some(h) => h.host_eq(x, y),
            None => x.ptr() == y.ptr(),
        },
        _ => false,
    })
}

/// A hash consistent with [`eq`] (equal values hash alike), looking `depth`
/// levels into nodes and lists: a fast filter before `==` (sketch element
/// membership).
pub fn eq_hash(ctx: &Ctx, v: &Value, depth: u32) -> R<u64> {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    if let Some(n) = num(v) {
        let x = as_f(n);
        // 0.0 == -0.0; ints compare equal to the floats of the same value.
        let x = if x == 0.0 { 0.0 } else { x };
        (1u8, x.to_bits()).hash(&mut h);
        return Ok(h.finish());
    }
    if let Some(t) = text(v) {
        (2u8, t).hash(&mut h);
        return Ok(h.finish());
    }
    match v {
        Value::None => 3u8.hash(&mut h),
        // Only what cannot change while the value sits in a sketch's element
        // list counts: a list grows (a sketch's own `elements`), a derived
        // field fills in on first read. Equal values still hash equal.
        Value::List(_) => 4u8.hash(&mut h),
        Value::Node(n) => {
            (5u8, n.class_name(), n.ty).hash(&mut h);
            if depth > 0 {
                rt::ensure_loaded(ctx, n)?;
                for (f, fi) in n.info().fields.iter().enumerate() {
                    if fi.value.is_derived() || matches!(fi.value, crate::schema::FieldValue::Expand { .. }) {
                        continue;
                    }
                    eq_hash(ctx, &n.raw(f as u8), depth - 1)?.hash(&mut h);
                }
            }
        }
        // Dicts and host values: compared by the host or item by item.
        _ => 6u8.hash(&mut h),
    }
    Ok(h.finish())
}

fn order(a: &Value, b: &Value, op: &str) -> R<Ordering> {
    if let (Some(x), Some(y)) = (num(a), num(b)) {
        return cmp_num(&x, &y).ok_or_else(|| Error::new(ErrorKind::Value, "nan"));
    }
    if let (Some(x), Some(y)) = (text(a), text(b)) {
        return Ok(x.cmp(y));
    }
    if let (Value::List(x), Value::List(y)) = (a, b) {
        let (xs, ys) = (x.items(), y.items());
        for (p, q) in xs.iter().zip(ys.iter()) {
            match order(p, q, op)? {
                Ordering::Equal => continue,
                o => return Ok(o),
            }
        }
        return Ok(xs.len().cmp(&ys.len()));
    }
    Err(Error::type_error(format!(
        "'{op}' not supported between instances of '{}' and '{}'",
        a.type_name(),
        b.type_name()
    )))
}

/// Comparisons with a NaN operand are all false.
fn cmp_op(a: &Value, b: &Value, op: &str, want: fn(Ordering) -> bool) -> R<bool> {
    match order(a, b, op) {
        Ok(o) => Ok(want(o)),
        Err(e) if e.kind == ErrorKind::Value => Ok(false),
        Err(e) => Err(e),
    }
}

pub fn lt(a: &Value, b: &Value) -> R<bool> {
    cmp_op(a, b, "<", |o| o == Ordering::Less)
}
pub fn le(a: &Value, b: &Value) -> R<bool> {
    cmp_op(a, b, "<=", |o| o != Ordering::Greater)
}
pub fn gt(a: &Value, b: &Value) -> R<bool> {
    cmp_op(a, b, ">", |o| o == Ordering::Greater)
}
pub fn ge(a: &Value, b: &Value) -> R<bool> {
    cmp_op(a, b, ">=", |o| o != Ordering::Less)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(x: f64) -> Value {
        Value::Float(x)
    }

    #[test]
    fn python_modulo() {
        let r = |a: Value, b: Value| match rem(&a, &b).unwrap() {
            Value::Int(i) => i as f64,
            Value::Float(x) => x,
            _ => panic!(),
        };
        assert_eq!(r(Value::Int(-7), Value::Int(3)), 2.0);
        assert_eq!(r(Value::Int(7), Value::Int(-3)), -2.0);
        assert_eq!(r(f(-7.5), f(2.0)), 0.5);
        assert_eq!(r(f(7.5), f(-2.0)), -0.5);
        assert!(r(f(-0.0), f(2.0)).is_sign_positive());
        assert!(rem(&Value::Int(1), &Value::Int(0)).is_err());
    }

    #[test]
    fn true_division_and_mixed_compare() {
        assert!(matches!(div(&Value::Int(1), &Value::Int(2)).unwrap(), Value::Float(x) if x == 0.5));
        assert!(div(&f(1.0), &f(0.0)).is_err());
        assert!(lt(&Value::Int(9007199254740993), &f(9007199254740994.0)).unwrap());
        assert!(!lt(&f(f64::NAN), &f(1.0)).unwrap());
        assert!(matches!(add(&Value::Bool(true), &Value::Int(1)).unwrap(), Value::Int(2)));
    }

    #[test]
    fn equality() {
        let ctx = Ctx::new(None);
        assert!(eq(&ctx, &Value::Int(1), &f(1.0)).unwrap());
        assert!(eq(&ctx, &Value::Bool(true), &Value::Int(1)).unwrap());
        assert!(!eq(&ctx, &Value::str("1"), &Value::Int(1)).unwrap());
        assert!(eq(&ctx, &Value::list(vec![f(1.0)]), &Value::list(vec![Value::Int(1)])).unwrap());
    }
}
