//! 訊息結構。純資料，不依賴任何 protobuf 套件。

use std::{collections::HashMap, fmt, sync::Arc};

use crate::value::OwnedValue;

/// 欄位、函數參數與結果的型別。
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Type {
    /// 布林
    Bool,
    /// 64 位元有號整數
    Int,
    /// 64 位元無號整數
    UInt,
    /// 64 位元浮點數
    Float,
    /// UTF-8 字串
    String,
    /// 位元組
    Bytes,
    /// 時間點
    Timestamp,
    /// 時長
    Duration,
    /// enum，內容是完整名稱
    Enum(Arc<str>),
    /// message，內容是完整名稱
    Message(Arc<str>),
    /// repeated 欄位或 list
    List(Arc<Type>),
    /// map，依序是 key 與 value 的型別
    Map(Arc<Type>, Arc<Type>),
}

impl Type {
    /// 元素型別為 `elem` 的 list。
    pub fn list(elem: Type) -> Self {
        Self::List(Arc::new(elem))
    }

    /// `key` 對應到 `value` 的 map。
    pub fn map(key: Type, value: Type) -> Self {
        Self::Map(Arc::new(key), Arc::new(value))
    }

    /// 指定完整名稱的 message。
    pub fn message(full_name: &str) -> Self {
        Self::Message(full_name.into())
    }

    /// 指定完整名稱的 enum。
    pub fn enumeration(full_name: &str) -> Self {
        Self::Enum(full_name.into())
    }
}

impl fmt::Display for Type {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bool => f.write_str("bool"),
            Self::Int => f.write_str("int"),
            Self::UInt => f.write_str("uint"),
            Self::Float => f.write_str("float"),
            Self::String => f.write_str("string"),
            Self::Bytes => f.write_str("bytes"),
            Self::Timestamp => f.write_str("timestamp"),
            Self::Duration => f.write_str("duration"),
            Self::Enum(name) | Self::Message(name) => f.write_str(name),
            Self::List(elem) => write!(f, "list<{elem}>"),
            Self::Map(key, value) => write!(f, "map<{key}, {value}>"),
        }
    }
}

/// 一個欄位的定義。
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct FieldDef {
    /// proto 裡的原名
    pub name: Arc<str>,
    /// 欄位編號，讀取資料時使用
    pub number: u32,
    /// 欄位型別
    pub ty: Type,
    /// 是否能分辨「未設定」與「設成預設值」
    pub has_presence: bool,
    /// proto2 自訂預設值；enum 以 `OwnedValue::Int` 表示編號
    pub default: Option<OwnedValue>,
    /// 由 descriptor 建立時才有，讀取時不必再依編號查一次
    #[cfg(feature = "prost-reflect")]
    pub(crate) descriptor: Option<Opaque<prost_reflect::FieldDescriptor>>,
}

/// 印出時省略內容：prost-reflect 的 descriptor 遇到遞迴型別，印出時會無限遞迴。
#[cfg(feature = "prost-reflect")]
#[derive(Clone)]
pub(crate) struct Opaque<T>(pub(crate) T);

#[cfg(feature = "prost-reflect")]
impl<T> fmt::Debug for Opaque<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("..")
    }
}

impl FieldDef {
    /// 沒有 presence、沒有自訂預設值的欄位。
    pub fn new(name: &str, number: u32, ty: Type) -> Self {
        Self {
            name: name.into(),
            number,
            ty,
            has_presence: false,
            default: None,
            #[cfg(feature = "prost-reflect")]
            descriptor: None,
        }
    }

    /// 標記為有 presence。
    pub fn with_presence(mut self) -> Self {
        self.has_presence = true;
        self
    }
}

/// 一個 message 的定義。
#[derive(Clone, Debug)]
pub struct MessageDef {
    full_name: Arc<str>,
    fields: Vec<Arc<FieldDef>>,
    by_name: HashMap<Arc<str>, usize>,
}

impl MessageDef {
    /// 完整名稱，例如 `acme.AuditEvent`。
    pub fn full_name(&self) -> &str {
        &self.full_name
    }

    /// 依名稱找欄位。
    pub fn field(&self, name: &str) -> Option<&Arc<FieldDef>> {
        self.by_name.get(name).map(|&index| &self.fields[index])
    }

    /// 所有欄位，依定義順序。
    pub fn fields(&self) -> impl Iterator<Item = &FieldDef> {
        self.fields.iter().map(AsRef::as_ref)
    }
}

/// 一個 enum 的定義。
#[derive(Clone, Debug)]
pub struct EnumDef {
    full_name: Arc<str>,
    values: Vec<(Arc<str>, i32)>,
}

impl EnumDef {
    /// 完整名稱，例如 `acme.EventType`。
    pub fn full_name(&self) -> &str {
        &self.full_name
    }

    /// 名稱對應的編號。
    pub fn number(&self, name: &str) -> Option<i32> {
        self.values.iter().find(|(n, _)| &**n == name).map(|(_, number)| *number)
    }

    /// 編號對應的名稱；有別名時取第一個。
    pub fn name(&self, number: i32) -> Option<&str> {
        self.values.iter().find(|(_, n)| *n == number).map(|(name, _)| &**name)
    }

    /// 所有成員名稱，依定義順序。
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.values.iter().map(|(name, _)| &**name)
    }

    /// 預設成員，也就是第一個定義的成員。
    pub fn default_number(&self) -> i32 {
        self.values.first().map_or(0, |(_, number)| *number)
    }
}

/// 建立 [`Schema`] 時的錯誤。
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum SchemaError {
    /// 沒有登記任何 root type
    #[error("schema has no root message type")]
    NoRoots,
    /// root type 不存在
    #[error("root type {0} is not defined")]
    UnknownRoot(String),
    /// 欄位引用了不存在的型別
    #[error("{message}.{field} refers to undefined type {type_name}")]
    UnknownType {
        /// 所在的 message
        message: String,
        /// 欄位名稱
        field: String,
        /// 找不到的型別
        type_name: String,
    },
    /// 同一個型別定義了兩次
    #[error("type {0} is defined more than once")]
    DuplicateType(String),
    /// 欄位名稱或編號重複
    #[error("{message}.{field} reuses a field name or number")]
    DuplicateField {
        /// 所在的 message
        message: String,
        /// 欄位名稱
        field: String,
    },
    /// map 的 key 只能是 bool、int、uint、string
    #[error("{message}.{field} has an invalid map key type")]
    InvalidMapKey {
        /// 所在的 message
        message: String,
        /// 欄位名稱
        field: String,
    },
    /// enum 沒有任何成員
    #[error("enum {0} has no values")]
    EmptyEnum(String),
}

/// 規則檢查時使用的全部型別定義。
#[derive(Clone, Debug)]
pub struct Schema {
    messages: HashMap<Arc<str>, Arc<MessageDef>>,
    enums: HashMap<Arc<str>, Arc<EnumDef>>,
    roots: Vec<Arc<str>>,
    #[cfg(feature = "prost-reflect")]
    pub(crate) pools: Option<Opaque<Arc<crate::record::DecodePools>>>,
}

impl Schema {
    /// 手動建立 schema，供其他資料後端或測試使用。
    pub fn builder() -> SchemaBuilder {
        SchemaBuilder::default()
    }

    /// 可以當作 batch 的型別，依登記順序。
    pub fn roots(&self) -> impl Iterator<Item = &str> {
        self.roots.iter().map(AsRef::as_ref)
    }

    /// 依完整名稱找 message。
    pub fn message(&self, full_name: &str) -> Option<&Arc<MessageDef>> {
        self.messages.get(full_name)
    }

    /// 依完整名稱找 enum。
    pub fn enumeration(&self, full_name: &str) -> Option<&Arc<EnumDef>> {
        self.enums.get(full_name)
    }
}

/// 逐步建立 [`Schema`]；所有檢查都在 [`SchemaBuilder::build`] 進行。
///
/// ```
/// use protorule::{FieldDef, Schema, Type};
///
/// let schema = Schema::builder()
///     .enumeration("shop.Status", &[("UNKNOWN", 0), ("PAID", 1)])
///     .message("shop.Item", vec![FieldDef::new("sku", 1, Type::String)])
///     .message(
///         "shop.Order",
///         vec![
///             FieldDef::new("status", 1, Type::enumeration("shop.Status")),
///             FieldDef::new("items", 2, Type::list(Type::message("shop.Item"))),
///             FieldDef::new("discount", 3, Type::Float).with_presence(),
///         ],
///     )
///     .root("shop.Order")
///     .build()?;
/// assert_eq!(schema.roots().collect::<Vec<_>>(), ["shop.Order"]);
/// # Ok::<(), protorule::SchemaError>(())
/// ```
#[derive(Clone, Debug, Default)]
pub struct SchemaBuilder {
    messages: Vec<(Arc<str>, Vec<FieldDef>)>,
    enums: Vec<EnumDef>,
    roots: Vec<Arc<str>>,
}

impl SchemaBuilder {
    /// 加入一個 message。
    pub fn message(mut self, full_name: &str, fields: Vec<FieldDef>) -> Self {
        self.messages.push((full_name.into(), fields));
        self
    }

    /// 加入一個 enum，第一個成員是預設值。
    pub fn enumeration(mut self, full_name: &str, values: &[(&str, i32)]) -> Self {
        let values = values.iter().map(|(name, number)| ((*name).into(), *number)).collect();
        self.enums.push(EnumDef { full_name: full_name.into(), values });
        self
    }

    /// 登記可以當作 batch 的型別；重複登記視為一次。
    pub fn root(mut self, full_name: &str) -> Self {
        if !self.roots.iter().any(|root| &**root == full_name) {
            self.roots.push(full_name.into());
        }
        self
    }

    /// 檢查並完成。
    pub fn build(self) -> Result<Schema, SchemaError> {
        let mut enums = HashMap::new();
        for def in self.enums {
            if def.values.is_empty() {
                return Err(SchemaError::EmptyEnum(def.full_name.to_string()));
            }
            let name = def.full_name.clone();
            if enums.insert(name.clone(), Arc::new(def)).is_some() {
                return Err(SchemaError::DuplicateType(name.to_string()));
            }
        }

        let mut messages = HashMap::new();
        for (full_name, fields) in self.messages {
            let mut by_name = HashMap::new();
            for (index, field) in fields.iter().enumerate() {
                let reused = fields[..index].iter().any(|other| other.number == field.number);
                if by_name.insert(field.name.clone(), index).is_some() || reused {
                    return Err(SchemaError::DuplicateField {
                        message: full_name.to_string(),
                        field: field.name.to_string(),
                    });
                }
            }
            let fields = fields.into_iter().map(Arc::new).collect();
            let def = MessageDef { full_name: full_name.clone(), fields, by_name };
            let duplicate = enums.contains_key(&full_name);
            if messages.insert(full_name.clone(), Arc::new(def)).is_some() || duplicate {
                return Err(SchemaError::DuplicateType(full_name.to_string()));
            }
        }

        let schema = Schema {
            messages,
            enums,
            roots: self.roots,
            #[cfg(feature = "prost-reflect")]
            pools: None,
        };
        for message in schema.messages.values() {
            for field in message.fields() {
                schema.check_field_type(message, field, &field.ty)?;
            }
        }
        if schema.roots.is_empty() {
            return Err(SchemaError::NoRoots);
        }
        if let Some(root) = schema.roots().find(|root| schema.message(root).is_none()) {
            return Err(SchemaError::UnknownRoot(root.to_owned()));
        }
        Ok(schema)
    }
}

impl Schema {
    fn check_field_type(
        &self,
        message: &MessageDef,
        field: &FieldDef,
        ty: &Type,
    ) -> Result<(), SchemaError> {
        let known = match ty {
            Type::Message(name) => self.messages.contains_key(name),
            Type::Enum(name) => self.enums.contains_key(name),
            Type::List(elem) => return self.check_field_type(message, field, elem),
            Type::Map(key, value) => {
                if !matches!(**key, Type::Bool | Type::Int | Type::UInt | Type::String) {
                    return Err(SchemaError::InvalidMapKey {
                        message: message.full_name.to_string(),
                        field: field.name.to_string(),
                    });
                }
                return self.check_field_type(message, field, value);
            }
            _ => true,
        };
        if known {
            return Ok(());
        }
        Err(SchemaError::UnknownType {
            message: message.full_name.to_string(),
            field: field.name.to_string(),
            type_name: ty.to_string(),
        })
    }
}

/// 找出最接近 `name` 的候選名稱。
///
/// 編輯距離不超過 2，且不超過名稱長度的三分之一（至少允許 1）。
pub(crate) fn suggest<'a>(
    name: &str,
    candidates: impl IntoIterator<Item = &'a str>,
) -> Option<&'a str> {
    let length = name.chars().count();
    if length < 2 {
        return None;
    }
    let limit = (length / 3).clamp(1, 2);
    candidates
        .into_iter()
        .map(|candidate| (edit_distance(name, candidate), candidate))
        .filter(|(distance, _)| *distance <= limit)
        .min_by_key(|(distance, _)| *distance)
        .map(|(_, candidate)| candidate)
}

/// 編輯距離，相鄰字元對調算一次，大小寫不同不計。
fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.to_lowercase().chars().collect();
    let b: Vec<char> = b.to_lowercase().chars().collect();
    let mut rows = vec![vec![0; b.len() + 1]; a.len() + 1];
    for (i, row) in rows.iter_mut().enumerate() {
        row[0] = i;
    }
    rows[0] = (0..=b.len()).collect();
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let replace = rows[i - 1][j - 1] + usize::from(a[i - 1] != b[j - 1]);
            let mut best = replace.min(rows[i - 1][j] + 1).min(rows[i][j - 1] + 1);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                best = best.min(rows[i - 2][j - 2] + 1);
            }
            rows[i][j] = best;
        }
    }
    rows[a.len()][b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(name: &str, number: u32) -> FieldDef {
        FieldDef::new(name, number, Type::String)
    }

    #[test]
    fn type_display() {
        assert_eq!(Type::list(Type::String).to_string(), "list<string>");
        assert_eq!(Type::map(Type::Int, Type::String).to_string(), "map<int, string>");
        assert_eq!(Type::message("acme.Geo").to_string(), "acme.Geo");
    }

    #[test]
    fn recursive_message() {
        let node = Type::message("t.Node");
        let schema = Schema::builder()
            .message("t.Node", vec![text("id", 1), FieldDef::new("next", 2, node).with_presence()])
            .root("t.Node")
            .build()
            .unwrap();
        assert_eq!(schema.message("t.Node").unwrap().field("next").unwrap().number, 2);
    }

    #[test]
    fn enum_lookup() {
        let schema = Schema::builder()
            .enumeration("t.Kind", &[("ZERO", 0), ("ONE", 1), ("UNO", 1)])
            .message("t.M", vec![FieldDef::new("kind", 1, Type::enumeration("t.Kind"))])
            .root("t.M")
            .build()
            .unwrap();
        let kind = schema.enumeration("t.Kind").unwrap();
        assert_eq!(kind.number("UNO"), Some(1));
        assert_eq!(kind.name(1), Some("ONE"));
        assert_eq!((kind.name(9), kind.default_number()), (None, 0));
    }

    #[test]
    fn build_errors() {
        let one = |field| Schema::builder().message("t.M", vec![field]).root("t.M").build();
        let names = |message: &str, field: &str| (message.to_owned(), field.to_owned());

        assert_eq!(
            Schema::builder().message("t.M", vec![]).build().unwrap_err(),
            SchemaError::NoRoots
        );
        assert_eq!(
            Schema::builder().root("t.X").build().unwrap_err(),
            SchemaError::UnknownRoot("t.X".into())
        );
        let (message, field) = names("t.M", "a");
        assert_eq!(
            one(FieldDef::new("a", 1, Type::list(Type::message("t.X")))).unwrap_err(),
            SchemaError::UnknownType { message, field, type_name: "t.X".into() }
        );
        let (message, field) = names("t.M", "a");
        assert_eq!(
            one(FieldDef::new("a", 1, Type::map(Type::Float, Type::Int))).unwrap_err(),
            SchemaError::InvalidMapKey { message, field }
        );
        for fields in [vec![text("a", 1), text("a", 2)], vec![text("a", 1), text("b", 1)]] {
            let error = Schema::builder().message("t.M", fields).root("t.M").build().unwrap_err();
            assert!(matches!(error, SchemaError::DuplicateField { .. }));
        }
        assert_eq!(
            Schema::builder().message("t.M", vec![]).message("t.M", vec![]).build().unwrap_err(),
            SchemaError::DuplicateType("t.M".into())
        );
        assert_eq!(
            Schema::builder().enumeration("t.E", &[]).build().unwrap_err(),
            SchemaError::EmptyEnum("t.E".into())
        );
    }

    #[test]
    fn suggestions() {
        let fields = ["amount", "country", "id"];
        assert_eq!(suggest("amout", fields), Some("amount"));
        assert_eq!(suggest("contry", fields), Some("country"));
        assert_eq!(suggest("EXPROT", ["LOGIN_OK", "EXPORT"]), Some("EXPORT"));
        assert_eq!(suggest("x", fields), None);
        assert_eq!(suggest("something", fields), None);
    }
}
