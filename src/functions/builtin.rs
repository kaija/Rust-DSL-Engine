//! 內建函數的共用部分。

use std::sync::Arc;

use super::{CallCx, Function, FunctionError, Signature, math, stats, string, time};
use crate::value::Value;

/// 全部內建函數。
pub(super) fn all() -> Vec<Builtin> {
    [string::all(), time::all(), math::all(), stats::all()].into_iter().flatten().collect()
}

/// 編譯期已知的參數，其餘為 `None`。
pub(super) type Constants<'c> = &'c [Option<Value<'static>>];

/// 執行期的計算。
pub(super) type Body = Box<
    dyn for<'a> Fn(&CallCx<'_>, &[Value<'a>]) -> Result<Value<'a>, FunctionError> + Send + Sync,
>;

type Prepare = Box<dyn Fn(Constants<'_>) -> Result<Body, FunctionError> + Send + Sync>;

/// 以 closure 定義的函數。
pub(super) struct Builtin {
    signature: Signature,
    stage: Stage,
}

enum Stage {
    /// 要先檢查常數參數，編譯規則時才產生計算方式
    Prepare(Prepare),
    Ready(Body),
}

/// 不需要在編譯期處理參數的函數。
pub(super) fn function(
    signature: Signature,
    call: impl for<'a> Fn(&CallCx<'_>, &[Value<'a>]) -> Result<Value<'a>, FunctionError>
    + Send
    + Sync
    + 'static,
) -> Builtin {
    Builtin { signature, stage: Stage::Ready(Box::new(call)) }
}

/// 編譯規則時依常數參數產生計算方式的函數。
pub(super) fn prepared(
    signature: Signature,
    prepare: impl Fn(Constants<'_>) -> Result<Body, FunctionError> + Send + Sync + 'static,
) -> Builtin {
    Builtin { signature, stage: Stage::Prepare(Box::new(prepare)) }
}

/// 協助編譯器推導 closure 的生命週期。
pub(super) fn body(
    call: impl for<'a> Fn(&CallCx<'_>, &[Value<'a>]) -> Result<Value<'a>, FunctionError>
    + Send
    + Sync
    + 'static,
) -> Body {
    Box::new(call)
}

impl Function for Builtin {
    fn signature(&self) -> Signature {
        self.signature.clone()
    }

    fn call<'a>(&self, cx: &CallCx<'_>, args: &[Value<'a>]) -> Result<Value<'a>, FunctionError> {
        match &self.stage {
            Stage::Ready(call) => call(cx, args),
            // 檢查器一定會先呼叫 specialize
            Stage::Prepare(_) => Err(FunctionError::Failed("function is not prepared".into())),
        }
    }

    fn specialize(
        &self,
        consts: &[Option<Value<'static>>],
    ) -> Result<Option<Arc<dyn Function>>, FunctionError> {
        let Stage::Prepare(prepare) = &self.stage else { return Ok(None) };
        let stage = Stage::Ready(prepare(consts)?);
        Ok(Some(Arc::new(Self { signature: self.signature.clone(), stage })))
    }
}

/// 參數與簽名不符。檢查器已排除，正常不會發生。
pub(super) fn mismatch() -> FunctionError {
    FunctionError::Failed("unexpected argument".into())
}

/// 第 `index` 個常數參數無效，會成為編譯錯誤。
pub(super) fn invalid(index: usize, message: impl Into<String>) -> FunctionError {
    FunctionError::Argument { index, message: message.into() }
}

/// 必須是常數的字串參數。
pub(super) fn constant_text(
    consts: Constants<'_>,
    index: usize,
    label: &str,
) -> Result<String, FunctionError> {
    match consts.get(index) {
        Some(Some(Value::Str(text))) => Ok(text.clone().into_owned()),
        _ => Err(invalid(index, format!("{label}要是常數"))),
    }
}
