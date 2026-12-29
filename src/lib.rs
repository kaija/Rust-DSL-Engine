//! 對一批同型別 protobuf message 執行規則比對。
//!
//! 規則是文字，載入時就完成語法與型別檢查，執行中可以替換。規則的寫法見
//! `docs/LANGUAGE.md`，內部設計見 `docs/DESIGN.md`。
//!
//! # 使用流程
//!
//! 1. [`Schema`]：有哪些 message type 與欄位，通常由 protobuf descriptor 建立
//! 2. [`Env`]：schema、自訂函數（[`Function`]、[`Aggregate`]）與資源上限（[`Limits`]）
//! 3. [`Engine`]：編譯 [`Rule`] 並持有目前啟用的 [`RuleSet`]，可以用 [`Engine::reload`] 替換
//! 4. [`Engine::eval`]：對一批 [`Record`] 求值，得到 [`EvalResult`]
//!
#![cfg_attr(feature = "prost-reflect", doc = "```no_run")]
#![cfg_attr(not(feature = "prost-reflect"), doc = "```ignore")]
//! use prost_reflect::DescriptorPool;
//! use protorule::{Engine, Env, EvalOptions, Rule, Schema};
//!
//! # fn receive() -> Vec<Vec<u8>> { Vec::new() }
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let pool = DescriptorPool::decode(std::fs::read("descriptors.bin")?.as_slice())?;
//! let schema = Schema::from_descriptor_pool(pool, &["acme.Order"])?;
//! let env = Env::builder().schema(schema).build()?;
//! let rules: Vec<Rule> = serde_json::from_str(&std::fs::read_to_string("rules.json")?)?;
//! let engine = Engine::new(env, rules)?;
//!
//! // 用同一份快照解碼並求值，就不會受到同時發生的 reload 影響
//! let rules = engine.snapshot();
//! let batch = receive()
//!     .iter()
//!     .map(|bytes| rules.decode("acme.Order", bytes))
//!     .collect::<Result<Vec<_>, _>>()?;
//! let result = rules.eval(&batch, &EvalOptions::new())?;
//! for hit in &result.hits {
//!     println!("{} {:?}", hit.rule_id, hit.emit);
//! }
//! for error in &result.errors {
//!     eprintln!("{error}");
//! }
//! # Ok(())
//! # }
//! ```
//!
//! # Feature
//!
//! `prost-reflect`（預設開啟）：由 `DescriptorPool` 建立 schema，並為 `DynamicMessage`
//! 實作 [`Record`]。關閉後可以用 [`Schema::builder`] 與自己的 [`Record`] 實作。

mod check;
mod engine;
mod env;
mod error;
mod eval;
mod functions;
mod record;
mod rule;
mod schema;
mod syntax;
mod value;

pub use engine::{
    Engine, EvalOptions, EvalResult, ReloadReport, RuleReport, RuleSet, UnknownTimeZone,
};
pub use env::{Env, EnvBuilder, EnvError, Limits};
pub use error::{
    CompileError, CompileErrors, ErrorCode, EvalError, RuleError, RuleErrorKind, Section,
};
pub use eval::{
    explain::{ExplainNode, ExplainSection, Explanation, NodeResult, Outcome, Scan},
    rule::Hit,
};
pub use functions::{Aggregate, CallCx, Function, FunctionError, Signature};
#[cfg(feature = "prost-reflect")]
pub use record::DecodeError;
pub use record::{ListAccess, MapAccess, Record, RecordError};
pub use rule::{OneOrMany, Rule};
pub use schema::{EnumDef, FieldDef, MessageDef, Schema, SchemaBuilder, SchemaError, Type};
pub use value::{ListRef, MapRef, MessageRef, OwnedValue, Value};

/// 讓 doctest 執行 README 的程式碼。
#[cfg(all(doctest, feature = "prost-reflect"))]
#[doc = include_str!("../README.md")]
struct Readme;
