//! 編譯規則所需的環境。

use std::{fmt, sync::Arc};

use crate::{
    functions::{
        Aggregate, DynAggregate, Function, Signature, registry::Registry, registry::erase,
    },
    schema::{Schema, Type},
};

/// 編譯與求值的資源上限。
///
/// ```
/// use protorule::Limits;
///
/// let mut limits = Limits::default();
/// limits.max_steps = 100_000;
/// ```
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Limits {
    /// 單一運算式原始碼的位元組數，預設 64 KiB
    pub max_source_len: usize,
    /// 運算式巢狀深度，預設 64。編譯與求值會依此深度遞迴，調高時要確認 stack 足夠
    pub max_depth: usize,
    /// 每條規則每次求值的步數，預設 1,000,000
    pub max_steps: u64,
    /// 單一字串結果的位元組數，預設 1 MiB
    pub max_string_len: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_source_len: 64 * 1024,
            max_depth: 64,
            max_steps: 1_000_000,
            max_string_len: 1024 * 1024,
        }
    }
}

/// 建立 [`Env`] 時的錯誤。
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum EnvError {
    /// 沒有設定 schema
    #[error("schema is not set")]
    MissingSchema,
    /// 函數名稱不是合法識別字，或是保留字
    #[error("{0:?} is not a valid function name")]
    InvalidName(String),
    /// 函數名稱與內建或其他自訂函數重複
    #[error("function {0} is already defined")]
    DuplicateFunction(String),
    /// 沒有宣告任何參數組合
    #[error("function {0} has no overloads")]
    NoOverloads(String),
    /// 參數或結果使用了 enum、message 或 map
    #[error("function {function} uses unsupported type {ty}")]
    UnsupportedType {
        /// 函數名稱
        function: String,
        /// 不支援的型別
        ty: Type,
    },
    /// 聚合函數沒有宣告元素的型別
    #[error("aggregate {0} must declare the element type as its first parameter")]
    MissingElement(String),
    /// 聚合函數的額外參數個數無法與 lambda 形式區分
    #[error("aggregate {0} has overloads that cannot be told apart from the lambda form")]
    AmbiguousArity(String),
}

/// 編譯規則所需的一切：schema、函數與資源上限。
///
/// 只想檢查規則時（例如在 CI）不需要 [`Engine`](crate::Engine)，用 [`Env::compile`] 即可：
///
/// ```
/// # use protorule::{FieldDef, Schema, Type};
/// # let schema = Schema::builder()
/// #     .message("shop.Order", vec![FieldDef::new("amount", 1, Type::Float)])
/// #     .root("shop.Order")
/// #     .build()?;
/// use protorule::{Env, ErrorCode, Rule};
///
/// let env = Env::builder().schema(schema).build()?;
/// let rule = Rule { id: "r".into(), when: "last.amout > 5".into(), ..Rule::default() };
/// let errors = env.compile(vec![rule]).unwrap_err();
/// let error = errors.iter().next().unwrap();
/// assert_eq!((error.code, error.line, error.column), (ErrorCode::E003, 1, 6));
/// println!("{errors}"); // 附原始碼、位置與修正建議
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone)]
pub struct Env {
    pub(crate) schema: Arc<Schema>,
    pub(crate) registry: Arc<Registry>,
    pub(crate) limits: Limits,
}

impl Env {
    /// 開始建立。
    pub fn builder() -> EnvBuilder {
        EnvBuilder::default()
    }
}

impl fmt::Debug for Env {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let roots: Vec<_> = self.schema.roots().collect();
        f.debug_struct("Env")
            .field("roots", &roots)
            .field("limits", &self.limits)
            .finish_non_exhaustive()
    }
}

/// 逐步建立 [`Env`]；所有檢查都在 [`EnvBuilder::build`] 進行。
#[derive(Default)]
pub struct EnvBuilder {
    schema: Option<Schema>,
    functions: Vec<Arc<dyn Function>>,
    aggregates: Vec<Arc<dyn DynAggregate>>,
    limits: Limits,
}

impl fmt::Debug for EnvBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names = |signatures: Vec<Signature>| -> Vec<_> {
            signatures.into_iter().map(|signature| signature.name).collect()
        };
        f.debug_struct("EnvBuilder")
            .field("functions", &names(self.functions.iter().map(|f| f.signature()).collect()))
            .field("aggregates", &names(self.aggregates.iter().map(|a| a.signature()).collect()))
            .field("limits", &self.limits)
            .finish_non_exhaustive()
    }
}

impl EnvBuilder {
    /// 設定 schema，必填。
    pub fn schema(mut self, schema: Schema) -> Self {
        self.schema = Some(schema);
        self
    }

    /// 加入純量函數。
    pub fn function(mut self, function: impl Function + 'static) -> Self {
        self.functions.push(Arc::new(function));
        self
    }

    /// 加入聚合函數。
    pub fn aggregate<A: Aggregate + 'static>(mut self, aggregate: A) -> Self {
        self.aggregates.push(erase(aggregate));
        self
    }

    /// 覆寫資源上限。
    pub fn limits(mut self, limits: Limits) -> Self {
        self.limits = limits;
        self
    }

    /// 檢查並完成。
    pub fn build(self) -> Result<Env, EnvError> {
        let schema = self.schema.ok_or(EnvError::MissingSchema)?;
        let mut registry = Registry::with_builtins()?;
        for function in self.functions {
            registry.add_function(function)?;
        }
        for aggregate in self.aggregates {
            registry.add_aggregate(aggregate)?;
        }
        Ok(Env { schema: Arc::new(schema), registry: Arc::new(registry), limits: self.limits })
    }
}
