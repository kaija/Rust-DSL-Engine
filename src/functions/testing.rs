//! 單元測試用的函數。

use super::{Aggregate, CallCx, Function, FunctionError, Signature};
use crate::{schema::Type, value::Value};

/// 多種參數組合：`pick(int)`、`pick(float)`、`pick(string, string…)`。
pub(crate) struct Pick;

impl Function for Pick {
    fn signature(&self) -> Signature {
        Signature::new("pick")
            .overload([Type::Float], Type::Float)
            .overload([Type::Int], Type::Int)
            .variadic([Type::String], Type::String, Type::String)
    }

    fn call<'a>(&self, _: &CallCx<'_>, args: &[Value<'a>]) -> Result<Value<'a>, FunctionError> {
        Ok(args[args.len() - 1].clone())
    }
}

/// 永遠失敗，或回傳與宣告不符的型別。
pub(crate) struct Broken;

impl Function for Broken {
    fn signature(&self) -> Signature {
        Signature::new("broken").overload([Type::Bool], Type::Int)
    }

    fn call<'a>(&self, _: &CallCx<'_>, args: &[Value<'a>]) -> Result<Value<'a>, FunctionError> {
        match args {
            [Value::Bool(true)] => Err(FunctionError::Failed("told to fail".into())),
            _ => Ok(Value::Str("not an int".into())),
        }
    }
}

/// `xs.spread(x, 值)` 或 `xs.spread(x, 值, 倍數)`：最大與最小的差。
pub(crate) struct Spread;

impl Aggregate for Spread {
    type State = (f64, Option<(f64, f64)>);

    fn signature(&self) -> Signature {
        Signature::new("spread")
            .overload([Type::Float], Type::Float)
            .overload([Type::Float, Type::Float], Type::Float)
    }

    fn init(&self, _: &CallCx<'_>, extra: &[Value<'_>]) -> Result<Self::State, FunctionError> {
        Ok((if let [Value::Float(scale)] = extra { *scale } else { 1.0 }, None))
    }

    fn step(&self, state: &mut Self::State, item: Value<'_>) -> Result<(), FunctionError> {
        let Value::Float(x) = item else { unreachable!("checked by signature") };
        let (low, high) = state.1.unwrap_or((x, x));
        state.1 = Some((low.min(x), high.max(x)));
        Ok(())
    }

    fn finish(&self, (scale, range): Self::State) -> Result<Value<'static>, FunctionError> {
        Ok(Value::Float(range.map_or(0.0, |(low, high)| (high - low) * scale)))
    }
}
