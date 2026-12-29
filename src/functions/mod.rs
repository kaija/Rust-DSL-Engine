//! 函數擴充介面。

mod builtin;
mod math;
pub(crate) mod registry;
mod stats;
mod string;
#[cfg(test)]
pub(crate) mod testing;
#[cfg(test)]
mod tests;
mod time;

use std::sync::Arc;

use jiff::{Timestamp, tz::TimeZone};

use crate::{env::Limits, error::RuleErrorKind, schema::Type, value::Value};

/// 純量函數，用 [`EnvBuilder::function`](crate::EnvBuilder::function) 加入。
///
/// ```
/// use protorule::{CallCx, Function, FunctionError, Signature, Type, Value};
///
/// /// `mask(s)`：只留下最後四個字。
/// struct Mask;
///
/// impl Function for Mask {
///     fn signature(&self) -> Signature {
///         Signature::new("mask").overload([Type::String], Type::String)
///     }
///
///     fn call<'a>(
///         &self,
///         _cx: &CallCx<'_>,
///         args: &[Value<'a>],
///     ) -> Result<Value<'a>, FunctionError> {
///         let [Value::Str(text)] = args else { unreachable!("已依 signature 檢查") };
///         let hidden = text.chars().count().saturating_sub(4);
///         let masked = text.chars().enumerate().map(|(i, c)| if i < hidden { '*' } else { c });
///         Ok(Value::Str(masked.collect::<String>().into()))
///     }
/// }
///
/// // 單獨測試函數，不需要引擎
/// let tz = jiff::tz::TimeZone::UTC;
/// let cx = CallCx::new(jiff::Timestamp::UNIX_EPOCH, &tz);
/// let masked = Mask.call(&cx, &[Value::Str("4111222233334444".into())])?;
/// assert!(matches!(masked, Value::Str(text) if text == "************4444"));
/// # Ok::<(), FunctionError>(())
/// ```
///
/// 需要在編譯規則時檢查或預先處理常數參數的例子，見 `examples/custom_function.rs`。
pub trait Function: Send + Sync {
    /// 名稱與可接受的參數。
    fn signature(&self) -> Signature;

    /// 計算結果。`args` 的個數與型別已依 [`Function::signature`] 檢查並轉型。
    ///
    /// 不可以因為參數內容而 panic。
    fn call<'a>(&self, cx: &CallCx<'_>, args: &[Value<'a>]) -> Result<Value<'a>, FunctionError>;

    /// 編譯規則時呼叫一次，可用來檢查常數參數或預先計算。
    ///
    /// 常數參數為 `Some`，其餘為 `None`。回傳 `Some` 會取代原函數；回傳 `Err`
    /// 會成為編譯錯誤。
    fn specialize(
        &self,
        consts: &[Option<Value<'static>>],
    ) -> Result<Option<Arc<dyn Function>>, FunctionError> {
        let _ = consts;
        Ok(None)
    }
}

/// 聚合函數，逐一處理集合的元素。用 [`EnvBuilder::aggregate`](crate::EnvBuilder::aggregate)
/// 加入。
///
/// 下面的函數在規則裡寫成 `xs.spread()` 或 `xs.spread(x, x.amount)`：
///
/// ```
/// use protorule::{Aggregate, CallCx, FunctionError, Signature, Type, Value};
///
/// /// 最大值與最小值的差。
/// struct Spread;
///
/// impl Aggregate for Spread {
///     type State = Option<(f64, f64)>;
///
///     fn signature(&self) -> Signature {
///         Signature::new("spread").overload([Type::Float], Type::Float)
///     }
///
///     fn init(&self, _: &CallCx<'_>, _: &[Value<'_>]) -> Result<Self::State, FunctionError> {
///         Ok(None)
///     }
///
///     fn step(&self, state: &mut Self::State, item: Value<'_>) -> Result<(), FunctionError> {
///         let Value::Float(value) = item else { unreachable!("已依 signature 檢查") };
///         let (min, max) = state.unwrap_or((value, value));
///         *state = Some((min.min(value), max.max(value)));
///         Ok(())
///     }
///
///     fn finish(&self, state: Self::State) -> Result<Value<'static>, FunctionError> {
///         Ok(Value::Float(state.map_or(0.0, |(min, max)| max - min)))
///     }
/// }
/// ```
pub trait Aggregate: Send + Sync {
    /// 走訪過程中的狀態。
    type State;

    /// 第一個參數是每個元素的值，其餘是額外參數。
    fn signature(&self) -> Signature;

    /// 建立初始狀態，`extra` 是額外參數。
    fn init(&self, cx: &CallCx<'_>, extra: &[Value<'_>]) -> Result<Self::State, FunctionError>;

    /// 處理一個元素。
    fn step(&self, state: &mut Self::State, item: Value<'_>) -> Result<(), FunctionError>;

    /// 產生結果；空集合也會呼叫。
    fn finish(&self, state: Self::State) -> Result<Value<'static>, FunctionError>;
}

/// 函數可以使用的求值環境。
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub struct CallCx<'c> {
    /// 本次求值的時間，同一次求值內固定不變
    pub now: Timestamp,
    /// 本次求值的時區
    pub tz: &'c TimeZone,
    /// 字串結果的位元組上限。求值器會檢查結果，但可能產生很長字串的函數要在配置
    /// 記憶體之前自己先檢查，超過時回傳 [`FunctionError::StringLimit`]
    pub max_string_len: usize,
}

impl<'c> CallCx<'c> {
    /// 字串上限為預設值的環境。求值時由引擎建立，自己建立只在單獨測試函數時需要。
    pub fn new(now: Timestamp, tz: &'c TimeZone) -> Self {
        Self { now, tz, max_string_len: Limits::default().max_string_len }
    }
}

/// 函數回報的錯誤，求值時對應到同名的 [`RuleErrorKind`]。
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum FunctionError {
    /// 一般失敗，對應 [`RuleErrorKind::Function`]
    #[error("{0}")]
    Failed(String),
    /// 轉型失敗
    #[error("{0}")]
    Conversion(String),
    /// 整數或時間超出範圍
    #[error("integer or time overflow")]
    Overflow,
    /// 結果不是有限的數值
    #[error("result is not a finite number")]
    NonFinite,
    /// 字串結果超過 [`CallCx::max_string_len`]
    #[error("string size limit exceeded")]
    StringLimit,
    /// 指明是哪個參數有問題，讓 [`Function::specialize`] 的錯誤能標在該參數上；
    /// 求值時等同 [`FunctionError::Failed`]
    #[error("{message}")]
    Argument {
        /// 參數位置，從 0 開始
        index: usize,
        /// 說明
        message: String,
    },
}

/// 函數名稱與所有可接受的參數組合。
#[derive(Clone, Debug)]
pub struct Signature {
    pub(crate) name: Arc<str>,
    pub(crate) overloads: Vec<Overload>,
}

#[derive(Clone, Debug)]
pub(crate) struct Overload {
    pub(crate) params: Vec<Type>,
    pub(crate) rest: Option<Type>,
    pub(crate) ret: Type,
}

impl Signature {
    /// 還沒有任何參數組合的函數。
    pub fn new(name: impl Into<Arc<str>>) -> Self {
        Self { name: name.into(), overloads: Vec::new() }
    }

    /// 加入一種參數組合。
    pub fn overload(mut self, params: impl Into<Vec<Type>>, ret: Type) -> Self {
        self.overloads.push(Overload { params: params.into(), rest: None, ret });
        self
    }

    /// 加入一種參數組合，固定參數之後可以再接任意個 `rest` 型別的參數。
    pub fn variadic(mut self, params: impl Into<Vec<Type>>, rest: Type, ret: Type) -> Self {
        self.overloads.push(Overload { params: params.into(), rest: Some(rest), ret });
        self
    }
}

impl Overload {
    /// 第 `index` 個參數的型別。
    pub(crate) fn param(&self, index: usize) -> Option<&Type> {
        self.params.get(index).or(self.rest.as_ref())
    }

    pub(crate) fn accepts_count(&self, count: usize) -> bool {
        count == self.params.len() || (self.rest.is_some() && count > self.params.len())
    }
}

/// 逐一取得元素的值，沒有下一個時為 `None`。
pub(crate) type NextItem<'n, 'a> = &'n mut dyn FnMut() -> Result<Option<Value<'a>>, RuleErrorKind>;

/// [`Aggregate`] 有關聯型別，不能當 trait object，由這層包裝。
///
/// 整個走訪都在 `run` 內，狀態留在 stack 上，因此不要求 `State: 'static`。
pub(crate) trait DynAggregate: Send + Sync {
    fn signature(&self) -> Signature;

    fn run<'a>(
        &self,
        cx: &CallCx<'_>,
        extra: &[Value<'a>],
        next: NextItem<'_, 'a>,
    ) -> Result<Value<'a>, RuleErrorKind>;
}

impl<A: Aggregate> DynAggregate for A {
    fn signature(&self) -> Signature {
        Aggregate::signature(self)
    }

    fn run<'a>(
        &self,
        cx: &CallCx<'_>,
        extra: &[Value<'a>],
        next: NextItem<'_, 'a>,
    ) -> Result<Value<'a>, RuleErrorKind> {
        let mut state = self.init(cx, extra)?;
        while let Some(item) = next()? {
            self.step(&mut state, item)?;
        }
        Ok(self.finish(state)?)
    }
}
