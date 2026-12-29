//! 純量運算。型別已由檢查器確認並轉換。

use std::cmp::Ordering;

use crate::{check::ir::Conversion, error::RuleErrorKind, syntax::ast::BinaryOp, value::Value};

type OpResult<'a> = Result<Value<'a>, RuleErrorKind>;

pub(super) fn arithmetic<'a>(
    op: BinaryOp,
    left: Value<'a>,
    right: Value<'a>,
    max_string_len: usize,
) -> OpResult<'a> {
    match (left, right) {
        (Value::Int(a), Value::Int(b)) => int(op, a, b),
        (Value::UInt(a), Value::UInt(b)) => uint(op, a, b),
        (Value::Float(a), Value::Float(b)) => float(op, a, b),
        (Value::Str(a), Value::Str(b)) => {
            if a.len().saturating_add(b.len()) > max_string_len {
                return Err(RuleErrorKind::StringLimit);
            }
            Ok(Value::Str((a.into_owned() + &b).into()))
        }
        (Value::Timestamp(a), Value::Timestamp(b)) => Ok(Value::Duration(a.duration_since(b))),
        (Value::Timestamp(a), Value::Duration(b)) => {
            let result = if op == BinaryOp::Sub { a.checked_sub(b) } else { a.checked_add(b) };
            result.map(Value::Timestamp).map_err(|_| RuleErrorKind::Overflow)
        }
        (Value::Duration(a), Value::Duration(b)) => {
            let result = if op == BinaryOp::Sub { a.checked_sub(b) } else { a.checked_add(b) };
            result.map(Value::Duration).ok_or(RuleErrorKind::Overflow)
        }
        _ => Err(unexpected()),
    }
}

fn int(op: BinaryOp, a: i64, b: i64) -> OpResult<'static> {
    let result = match op {
        BinaryOp::Add => a.checked_add(b),
        BinaryOp::Sub => a.checked_sub(b),
        BinaryOp::Mul => a.checked_mul(b),
        BinaryOp::Rem if b == 0 => return Err(RuleErrorKind::DivisionByZero),
        // i64::MIN % -1 的數學結果是 0，checked_rem 會當成溢位
        BinaryOp::Rem => Some(a.wrapping_rem(b)),
        _ => return Err(unexpected()),
    };
    result.map(Value::Int).ok_or(RuleErrorKind::Overflow)
}

fn uint(op: BinaryOp, a: u64, b: u64) -> OpResult<'static> {
    let result = match op {
        BinaryOp::Add => a.checked_add(b),
        BinaryOp::Mul => a.checked_mul(b),
        BinaryOp::Rem if b == 0 => return Err(RuleErrorKind::DivisionByZero),
        BinaryOp::Rem => Some(a % b),
        BinaryOp::Sub => return to_int(i128::from(a) - i128::from(b)).map(Value::Int),
        _ => return Err(unexpected()),
    };
    result.map(Value::UInt).ok_or(RuleErrorKind::Overflow)
}

fn float(op: BinaryOp, a: f64, b: f64) -> OpResult<'static> {
    let result = match op {
        BinaryOp::Add => a + b,
        BinaryOp::Sub => a - b,
        BinaryOp::Mul => a * b,
        BinaryOp::Div if b == 0.0 => return Err(RuleErrorKind::DivisionByZero),
        BinaryOp::Div => a / b,
        _ => return Err(unexpected()),
    };
    finite(result, a.is_finite() && b.is_finite()).map(Value::Float)
}

/// 輸入都是有限值，結果卻不是時回報錯誤。
pub(super) fn finite(result: f64, inputs_finite: bool) -> Result<f64, RuleErrorKind> {
    if inputs_finite && !result.is_finite() { Err(RuleErrorKind::NonFinite) } else { Ok(result) }
}

pub(super) fn to_int(value: i128) -> Result<i64, RuleErrorKind> {
    i64::try_from(value).map_err(|_| RuleErrorKind::Overflow)
}

pub(super) fn negate(value: Value<'_>) -> OpResult<'_> {
    match value {
        Value::Int(v) => to_int(-i128::from(v)).map(Value::Int),
        Value::UInt(v) => to_int(-i128::from(v)).map(Value::Int),
        Value::Float(v) => Ok(Value::Float(-v)),
        Value::Duration(v) => v.checked_neg().map(Value::Duration).ok_or(RuleErrorKind::Overflow),
        _ => Err(unexpected()),
    }
}

fn unexpected() -> RuleErrorKind {
    RuleErrorKind::Record("unexpected kind of value".into())
}

/// `==`、`!=`、`<`、`<=`、`>`、`>=`。
pub(super) fn comparison(op: BinaryOp, left: &Value<'_>, right: &Value<'_>) -> bool {
    let order = compare(left, right);
    match op {
        BinaryOp::Eq => order == Some(Ordering::Equal),
        BinaryOp::Ne => order != Some(Ordering::Equal),
        BinaryOp::Lt => order.is_some_and(Ordering::is_lt),
        BinaryOp::Le => order.is_some_and(Ordering::is_le),
        BinaryOp::Gt => order.is_some_and(Ordering::is_gt),
        BinaryOp::Ge => order.is_some_and(Ordering::is_ge),
        _ => false,
    }
}

/// 數值以數學上的大小比較，不經過浮點捨入。有 NaN 時為 `None`。
pub(super) fn compare(left: &Value<'_>, right: &Value<'_>) -> Option<Ordering> {
    match (left, right) {
        (Value::Float(a), Value::Float(b)) => a.partial_cmp(b),
        (Value::Float(a), b) => compare_with_float(integer(b)?, *a).map(Ordering::reverse),
        (a, Value::Float(b)) => compare_with_float(integer(a)?, *b),
        (Value::Bool(a), Value::Bool(b)) => Some(a.cmp(b)),
        (Value::Str(a), Value::Str(b)) => Some(a.as_bytes().cmp(b.as_bytes())),
        (Value::Bytes(a), Value::Bytes(b)) => Some(a.cmp(b)),
        (Value::Timestamp(a), Value::Timestamp(b)) => Some(a.cmp(b)),
        (Value::Duration(a), Value::Duration(b)) => Some(a.cmp(b)),
        (Value::Enum(a), Value::Enum(b)) => Some(a.cmp(b)),
        (a, b) => Some(integer(a)?.cmp(&integer(b)?)),
    }
}

fn integer(value: &Value<'_>) -> Option<i128> {
    match value {
        Value::Int(v) => Some(i128::from(*v)),
        Value::UInt(v) => Some(i128::from(*v)),
        _ => None,
    }
}

/// `int` 來自 i64 或 u64，絕對值小於 2^65。
fn compare_with_float(int: i128, float: f64) -> Option<Ordering> {
    const LIMIT: f64 = 36_893_488_147_419_103_232.0; // 2^65
    if float.is_nan() {
        None
    } else if float >= LIMIT {
        Some(Ordering::Less)
    } else if float <= -LIMIT {
        Some(Ordering::Greater)
    } else {
        // 在這個範圍內，去掉小數後可以精確轉成 i128
        let whole = int.cmp(&(float.trunc() as i128));
        Some(whole.then(0.0_f64.total_cmp(&(float.fract() + 0.0))))
    }
}

pub(super) fn convert(target: Conversion, value: Value<'_>) -> OpResult<'_> {
    let failed = |message: &str| RuleErrorKind::Conversion(message.to_owned());
    Ok(match (target, value) {
        (Conversion::Int, Value::Int(v)) => Value::Int(v),
        (Conversion::Int, Value::UInt(v)) => {
            Value::Int(i64::try_from(v).map_err(|_| failed("uint is out of int range"))?)
        }
        (Conversion::Int, Value::Float(v)) => {
            // 2^63 可以精確表示，i64::MAX 不行
            const LIMIT: f64 = 9_223_372_036_854_775_808.0;
            if !(-LIMIT..LIMIT).contains(&v.trunc()) {
                return Err(failed("float is out of int range"));
            }
            Value::Int(v as i64)
        }
        (Conversion::Int, Value::Bool(v)) => Value::Int(i64::from(v)),
        (Conversion::Int, Value::Enum(v)) => Value::Int(i64::from(v)),
        (Conversion::Int, Value::Str(v)) => {
            Value::Int(v.parse().map_err(|_| failed("string is not a valid int"))?)
        }
        (Conversion::Float, Value::Int(v)) => Value::Float(v as f64),
        (Conversion::Float, Value::UInt(v)) => Value::Float(v as f64),
        (Conversion::Float, Value::Float(v)) => Value::Float(v),
        (Conversion::Float, Value::Str(v)) => {
            let parsed = v.parse().ok().filter(|v: &f64| v.is_finite());
            Value::Float(parsed.ok_or_else(|| failed("string is not a valid float"))?)
        }
        (Conversion::Bool, Value::Bool(v)) => Value::Bool(v),
        (Conversion::Bool, Value::Str(v)) => match &*v {
            "true" => Value::Bool(true),
            "false" => Value::Bool(false),
            _ => return Err(failed("string is not a valid bool")),
        },
        (Conversion::String, value) => Value::Str(match value {
            Value::Str(v) => v,
            Value::Bool(v) => v.to_string().into(),
            Value::Int(v) => v.to_string().into(),
            Value::UInt(v) => v.to_string().into(),
            Value::Float(v) => v.to_string().into(),
            Value::Timestamp(v) => v.to_string().into(),
            Value::Duration(v) => v.to_string().into(),
            Value::Bytes(v) => String::from_utf8(v.into_owned())
                .map_err(|_| failed("bytes are not valid UTF-8"))?
                .into(),
            _ => return Err(unexpected()),
        }),
        _ => return Err(unexpected()),
    })
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    /// 另一種算法：把浮點數拆成 `尾數 × 2^指數`，兩邊同乘後以整數比較。
    fn reference(int: i128, float: f64) -> Option<Ordering> {
        if float.is_nan() {
            return None;
        }
        let bits = float.to_bits();
        let sign = if float.is_sign_negative() { -1 } else { 1 };
        let exponent_bits = i32::try_from((bits >> 52) & 0x7FF).unwrap();
        let fraction = i128::from(bits & ((1 << 52) - 1));
        if exponent_bits == 0x7FF {
            return Some(0.cmp(&sign));
        }
        let (mantissa, exponent) = match exponent_bits {
            0 => (fraction, -1074),
            e => (fraction | (1 << 52), e - 1075),
        };
        let mantissa = mantissa * sign;
        Some(match exponent {
            0..=70 => int.cmp(&(mantissa << exponent)),
            71.. => 0.cmp(&sign),
            -60..=-1 => (int << -exponent).cmp(&mantissa),
            // 絕對值小於 1
            _ if int == 0 => 0.cmp(&mantissa),
            _ => int.cmp(&0),
        })
    }

    fn numbers() -> impl Strategy<Value = Value<'static>> {
        prop_oneof![
            any::<i64>().prop_map(Value::Int),
            (-3_i64..3).prop_map(Value::Int),
            any::<u64>().prop_map(Value::UInt),
            any::<f64>().prop_map(Value::Float),
            any::<i64>().prop_map(|v| Value::Float(v as f64)),
            any::<u64>().prop_map(|v| Value::Float(v as f64)),
            (-12_i32..12).prop_map(|v| Value::Float(f64::from(v) / 4.0)),
        ]
    }

    proptest! {
        #[test]
        fn comparison_is_exact(a in numbers(), b in numbers()) {
            let expected = match (&a, &b) {
                (Value::Float(a), Value::Float(b)) => a.partial_cmp(b),
                (Value::Float(a), b) => {
                    reference(integer(b).unwrap(), *a).map(Ordering::reverse)
                }
                (a, Value::Float(b)) => reference(integer(a).unwrap(), *b),
                (a, b) => Some(integer(a).unwrap().cmp(&integer(b).unwrap())),
            };
            prop_assert_eq!(compare(&a, &b), expected);
        }

        /// 同一個整數與它最接近的浮點數，最容易出錯。
        #[test]
        fn comparison_near_equality(v in any::<i64>(), offset in -2_i64..=2) {
            let int = v.saturating_add(offset);
            let float = v as f64;
            let expected = reference(i128::from(int), float);
            prop_assert_eq!(compare(&Value::Int(int), &Value::Float(float)), expected);
        }
    }

    #[test]
    fn remainder_of_minimum() {
        assert!(matches!(int(BinaryOp::Rem, i64::MIN, -1), Ok(Value::Int(0))));
    }
}
