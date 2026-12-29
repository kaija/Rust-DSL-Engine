//! 數學函數。

use super::{
    FunctionError, Signature,
    builtin::{Builtin, body, function, invalid, mismatch, prepared},
};
use crate::{schema::Type, value::Value};

/// `round` 的小數位數上限，再多就超過 f64 的精度。
const MAX_DIGITS: i64 = 15;

pub(super) fn all() -> Vec<Builtin> {
    vec![
        abs(),
        round(),
        unary("ceil", f64::ceil),
        unary("floor", f64::floor),
        unary("sqrt", f64::sqrt),
        unary("exp", f64::exp),
        function(
            Signature::new("pow").overload([Type::Float, Type::Float], Type::Float),
            |_, args| {
                let [Value::Float(x), Value::Float(y)] = args else { return Err(mismatch()) };
                finite(x.powf(*y), &[*x, *y])
            },
        ),
        function(
            Signature::new("log")
                .overload([Type::Float], Type::Float)
                .overload([Type::Float, Type::Float], Type::Float),
            |_, args| match args {
                [Value::Float(x)] => finite(x.ln(), &[*x]),
                [Value::Float(x), Value::Float(base)] => finite(log(*x, *base), &[*x, *base]),
                _ => Err(mismatch()),
            },
        ),
    ]
}

/// 輸入都是有限值，結果卻不是時回報錯誤。
fn finite(result: f64, inputs: &[f64]) -> Result<Value<'static>, FunctionError> {
    if !result.is_finite() && inputs.iter().all(|input| input.is_finite()) {
        return Err(FunctionError::NonFinite);
    }
    Ok(Value::Float(result))
}

fn unary(name: &str, compute: fn(f64) -> f64) -> Builtin {
    let signature = Signature::new(name).overload([Type::Float], Type::Float);
    function(signature, move |_, args| match args {
        [Value::Float(x)] => finite(compute(*x), &[*x]),
        _ => Err(mismatch()),
    })
}

/// 常用底數有專用算法，`log(1000, 10)` 才會剛好是 3。
fn log(x: f64, base: f64) -> f64 {
    if base == 2.0 {
        x.log2()
    } else if base == 10.0 {
        x.log10()
    } else {
        x.log(base)
    }
}

fn abs() -> Builtin {
    let signature = [Type::Int, Type::UInt, Type::Float, Type::Duration]
        .into_iter()
        .fold(Signature::new("abs"), |signature, ty| signature.overload([ty.clone()], ty));
    function(signature, |_, args| match args {
        [Value::Int(x)] => x.checked_abs().map(Value::Int).ok_or(FunctionError::Overflow),
        [Value::UInt(x)] => Ok(Value::UInt(*x)),
        [Value::Float(x)] => Ok(Value::Float(x.abs())),
        [Value::Duration(x)] if x.is_negative() => {
            x.checked_neg().map(Value::Duration).ok_or(FunctionError::Overflow)
        }
        [Value::Duration(x)] => Ok(Value::Duration(*x)),
        _ => Err(mismatch()),
    })
}

fn round() -> Builtin {
    let signature = Signature::new("round")
        .overload([Type::Float], Type::Float)
        .overload([Type::Float, Type::Int], Type::Float);
    prepared(signature, |consts| {
        let digits = match consts.get(1) {
            None => 0,
            Some(Some(Value::Int(digits @ 0..=MAX_DIGITS))) => *digits,
            Some(Some(_)) => {
                return Err(invalid(1, format!("小數位數要在 0 到 {MAX_DIGITS} 之間")));
            }
            Some(None) => return Err(invalid(1, "小數位數要是常數")),
        };
        // 10^15 以內都能精確表示
        let factor = (0..digits).fold(1.0, |factor, _| factor * 10.0);
        Ok(body(move |_, args| {
            let Some(Value::Float(x)) = args.first() else { return Err(mismatch()) };
            let scaled = x * factor;
            // 超過這個範圍，f64 本來就沒有更細的位數可以捨去，再乘除只會引入誤差
            let precise = scaled.abs() < 1.0 / f64::EPSILON;
            Ok(Value::Float(if precise { scaled.round() / factor } else { *x }))
        }))
    })
}
