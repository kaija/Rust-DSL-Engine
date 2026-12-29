//! 資料來源的抽象。

#[cfg(feature = "prost-reflect")]
mod prost;
#[cfg(test)]
pub(crate) mod testing;

#[cfg(feature = "prost-reflect")]
pub use self::prost::DecodeError;
#[cfg(feature = "prost-reflect")]
pub(crate) use self::prost::DecodePools;

use std::{borrow::Cow, fmt};

use crate::{
    schema::{FieldDef, Type},
    value::Value,
};

/// 一筆可以被規則讀取的 message。
///
/// 開啟 `prost-reflect` feature 時，`DynamicMessage` 已經有實作。為自己的型別實作的例子：
///
/// ```
/// use std::borrow::Cow;
///
/// use protorule::{
///     Engine, Env, EvalOptions, FieldDef, Record, RecordError, Rule, Schema, Type, Value,
/// };
///
/// struct Order {
///     country: String,
///     amount: f64,
/// }
///
/// impl Record for Order {
///     fn type_name(&self) -> Cow<'_, str> {
///         "shop.Order".into()
///     }
///
///     fn get<'a>(&'a self, field: &'a FieldDef) -> Result<Option<Value<'a>>, RecordError> {
///         Ok(match field.number {
///             1 if !self.country.is_empty() => Some(Value::Str(self.country.as_str().into())),
///             2 if self.amount != 0.0 => Some(Value::Float(self.amount)),
///             _ => None,
///         })
///     }
/// }
///
/// let fields =
///     vec![FieldDef::new("country", 1, Type::String), FieldDef::new("amount", 2, Type::Float)];
/// let schema = Schema::builder().message("shop.Order", fields).root("shop.Order").build()?;
/// let env = Env::builder().schema(schema).build()?;
/// let rule = Rule {
///     id: "big-order".into(),
///     when: r#"last.country == "TW" && last.amount > 1000"#.into(),
///     ..Rule::default()
/// };
/// let engine = Engine::new(env, vec![rule])?;
///
/// let batch = [Order { country: "TW".into(), amount: 1500.0 }];
/// assert_eq!(engine.eval(&batch, &EvalOptions::new())?.hits.len(), 1);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub trait Record: Send + Sync {
    /// 完整型別名稱，例如 `acme.AuditEvent`。
    fn type_name(&self) -> Cow<'_, str>;

    /// 是否為指定型別。可覆寫以避免配置字串。
    fn is_type(&self, name: &str) -> bool {
        self.type_name() == name
    }

    /// 讀取欄位，沒有值時回傳 `None`。
    ///
    /// 沒有 presence 的欄位，值等於預設值也算沒有值。實際資料與 `field.ty`
    /// 不符時回傳錯誤，不可以 panic。
    fn get<'a>(&'a self, field: &'a FieldDef) -> Result<Option<Value<'a>>, RecordError>;
}

/// 讓 batch 可以放引用，不需要複製 message。
impl<R: Record + ?Sized> Record for &R {
    fn type_name(&self) -> Cow<'_, str> {
        (**self).type_name()
    }

    fn is_type(&self, name: &str) -> bool {
        (**self).is_type(name)
    }

    fn get<'a>(&'a self, field: &'a FieldDef) -> Result<Option<Value<'a>>, RecordError> {
        (**self).get(field)
    }
}

/// record 內的 list。
#[allow(clippy::len_without_is_empty)]
pub trait ListAccess: Send + Sync {
    /// 元素個數。
    fn len(&self) -> usize;

    /// 讀取一個元素；超出範圍時回傳 `None`。
    fn get<'a>(&'a self, index: usize, elem: &'a Type) -> Result<Option<Value<'a>>, RecordError>;
}

/// record 內的 map。
#[allow(clippy::len_without_is_empty)]
pub trait MapAccess: Send + Sync {
    /// 項目個數。
    fn len(&self) -> usize;

    /// 依 key 讀取；沒有該 key 時回傳 `None`。
    fn get<'a>(
        &'a self,
        key: &Value<'_>,
        value: &'a Type,
    ) -> Result<Option<Value<'a>>, RecordError>;
}

/// 資料與 schema 不符，通常是用舊 schema 解碼的 message。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordError {
    location: String,
    expected: String,
    actual: String,
}

impl RecordError {
    /// `location` 是欄位名稱，`expected` 是 schema 的型別，`actual` 描述實際資料。
    pub fn new(location: &str, expected: &Type, actual: impl fmt::Display) -> Self {
        Self {
            location: location.to_owned(),
            expected: expected.to_string(),
            actual: actual.to_string(),
        }
    }
}

impl fmt::Display for RecordError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: expected {}, found {}", self.location, self.expected, self.actual)
    }
}

impl std::error::Error for RecordError {}
