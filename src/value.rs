//! 求值時的值。

use std::{borrow::Cow, fmt, sync::Arc};

use jiff::{SignedDuration, Timestamp};
use serde::Serializer;

use crate::{
    record::{ListAccess, MapAccess, Record, RecordError},
    schema::{EnumDef, FieldDef, Schema, Type},
};

/// 求值過程中的值，可以借用 record 內的資料。
#[derive(Clone)]
#[non_exhaustive]
pub enum Value<'a> {
    /// 布林
    Bool(bool),
    /// 有號整數
    Int(i64),
    /// 無號整數
    UInt(u64),
    /// 浮點數
    Float(f64),
    /// 字串
    Str(Cow<'a, str>),
    /// 位元組
    Bytes(Cow<'a, [u8]>),
    /// 時間點
    Timestamp(Timestamp),
    /// 時長
    Duration(SignedDuration),
    /// enum 編號；所屬 enum 由運算式的型別得知
    Enum(i32),
    /// message
    Message(MessageRef<'a>),
    /// list
    List(ListRef<'a>),
    /// map
    Map(MapRef<'a>),
}

impl Value<'_> {
    /// 借用同一份內容，不複製字串。
    pub(crate) fn borrowed(&self) -> Value<'_> {
        match self {
            Self::Str(v) => Value::Str(Cow::Borrowed(v)),
            Self::Bytes(v) => Value::Bytes(Cow::Borrowed(v)),
            other => other.clone(),
        }
    }

    /// 是否符合宣告的型別。enum 與 message 只看種類，不看名稱。
    pub(crate) fn matches(&self, ty: &Type) -> bool {
        match (self, ty) {
            (Self::Bool(_), Type::Bool)
            | (Self::Int(_), Type::Int)
            | (Self::UInt(_), Type::UInt)
            | (Self::Float(_), Type::Float)
            | (Self::Str(_), Type::String)
            | (Self::Bytes(_), Type::Bytes)
            | (Self::Timestamp(_), Type::Timestamp)
            | (Self::Duration(_), Type::Duration)
            | (Self::Enum(_), Type::Enum(_))
            | (Self::Message(_), Type::Message(_))
            | (Self::Map(_), Type::Map(..)) => true,
            (Self::List(list), Type::List(elem)) => match &list.0 {
                ListRepr::Owned(items) => items.iter().all(|item| item.matches(elem)),
                ListRepr::Borrowed { elem: actual, .. } => **actual == **elem,
            },
            _ => false,
        }
    }
}

impl fmt::Debug for Value<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bool(v) => write!(f, "{v}"),
            Self::Int(v) => write!(f, "{v}"),
            Self::UInt(v) => write!(f, "{v}u"),
            Self::Float(v) => write!(f, "{v:?}"),
            Self::Str(v) => write!(f, "{v:?}"),
            Self::Bytes(v) => write!(f, "{v:?}"),
            Self::Timestamp(v) => write!(f, "{v}"),
            Self::Duration(v) => write!(f, "{v}"),
            Self::Enum(v) => write!(f, "enum({v})"),
            Self::Message(v) => write!(f, "{v:?}"),
            Self::List(v) => write!(f, "{v:?}"),
            Self::Map(v) => write!(f, "{v:?}"),
        }
    }
}

/// 對一個 message 的引用。
#[derive(Clone, Copy)]
pub struct MessageRef<'a>(MessageRepr<'a>);

#[derive(Clone, Copy)]
enum MessageRepr<'a> {
    Record { msg: &'a dyn Record, index: Option<u32> },
    Empty,
}

impl<'a> MessageRef<'a> {
    /// 引用一個 message。
    pub fn new(msg: &'a dyn Record) -> Self {
        Self(MessageRepr::Record { msg, index: None })
    }

    /// 所有欄位都沒有值的 message。
    pub fn empty() -> Self {
        Self(MessageRepr::Empty)
    }

    /// 讀取欄位；沒有值時為 `None`。
    pub fn get(&self, field: &'a FieldDef) -> Result<Option<Value<'a>>, RecordError> {
        match self.0 {
            MessageRepr::Record { msg, .. } => expect(msg.get(field)?, &field.name, &field.ty),
            MessageRepr::Empty => Ok(None),
        }
    }

    /// batch 裡的一筆，帶有輸入索引。
    pub(crate) fn batch_item(msg: &'a dyn Record, index: u32) -> Self {
        Self(MessageRepr::Record { msg, index: Some(index) })
    }

    pub(crate) fn index(&self) -> Option<u32> {
        match self.0 {
            MessageRepr::Record { index, .. } => index,
            MessageRepr::Empty => None,
        }
    }
}

impl fmt::Debug for MessageRef<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            MessageRepr::Record { msg, index: Some(index) } => {
                write!(f, "{}#{index}", msg.type_name())
            }
            MessageRepr::Record { msg, index: None } => f.write_str(&msg.type_name()),
            MessageRepr::Empty => f.write_str("(empty message)"),
        }
    }
}

/// 對一個 list 的引用。
#[derive(Clone)]
pub struct ListRef<'a>(ListRepr<'a>);

#[derive(Clone)]
enum ListRepr<'a> {
    Owned(Arc<[Value<'a>]>),
    Borrowed { src: &'a dyn ListAccess, elem: &'a Type },
}

impl<'a> ListRef<'a> {
    /// 引用 record 內的 list。
    pub fn new(src: &'a dyn ListAccess, elem: &'a Type) -> Self {
        Self(ListRepr::Borrowed { src, elem })
    }

    /// 由值建立。
    pub fn from_values(values: impl Into<Arc<[Value<'a>]>>) -> Self {
        Self(ListRepr::Owned(values.into()))
    }

    /// 元素個數。
    pub fn len(&self) -> usize {
        match &self.0 {
            ListRepr::Owned(items) => items.len(),
            ListRepr::Borrowed { src, .. } => src.len(),
        }
    }

    /// 是否沒有元素。
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// 第 `index` 個元素；超出範圍時為 `None`。
    pub fn get(&self, index: usize) -> Result<Option<Value<'a>>, RecordError> {
        match &self.0 {
            ListRepr::Owned(items) => Ok(items.get(index).cloned()),
            ListRepr::Borrowed { src, elem } => expect(src.get(index, elem)?, "list element", elem),
        }
    }

    /// 依序走訪。
    pub fn iter(&self) -> impl Iterator<Item = Result<Value<'a>, RecordError>> + '_ {
        (0..self.len()).filter_map(|index| self.get(index).transpose())
    }
}

impl fmt::Debug for ListRef<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut list = f.debug_list();
        for item in self.iter() {
            match item {
                Ok(value) => list.entry(&value),
                Err(error) => list.entry(&error),
            };
        }
        list.finish()
    }
}

/// 對一個 map 的引用。
#[derive(Clone, Copy)]
pub struct MapRef<'a>(Option<(&'a dyn MapAccess, &'a Type)>);

impl<'a> MapRef<'a> {
    /// 引用 record 內的 map，`value` 是值的型別。
    pub fn new(src: &'a dyn MapAccess, value: &'a Type) -> Self {
        Self(Some((src, value)))
    }

    /// 空的 map。
    pub fn empty() -> Self {
        Self(None)
    }

    /// 項目個數。
    pub fn len(&self) -> usize {
        self.0.map_or(0, |(src, _)| src.len())
    }

    /// 是否沒有項目。
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// 依 key 取值；沒有該 key 時為 `None`。
    pub fn get(&self, key: &Value<'_>) -> Result<Option<Value<'a>>, RecordError> {
        match self.0 {
            Some((src, value)) => expect(src.get(key, value)?, "map value", value),
            None => Ok(None),
        }
    }
}

impl fmt::Debug for MapRef<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "map({} entries)", self.len())
    }
}

/// 自訂的 `Record` 可能回傳與 schema 不符的值，讀取時就擋下來。
fn expect<'a>(
    value: Option<Value<'a>>,
    location: &str,
    ty: &Type,
) -> Result<Option<Value<'a>>, RecordError> {
    match value {
        Some(value) if !value.matches(ty) => {
            Err(RecordError::new(location, ty, "another kind of value"))
        }
        value => Ok(value),
    }
}

/// 可脫離 batch 生命週期的結果值。
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
#[serde(untagged)]
#[non_exhaustive]
pub enum OwnedValue {
    /// 布林
    Bool(bool),
    /// 有號整數
    Int(i64),
    /// 無號整數
    UInt(u64),
    /// 浮點數
    Float(f64),
    /// 字串；enum 也以名稱輸出成字串
    String(String),
    /// 位元組
    Bytes(Vec<u8>),
    /// 時間點，序列化為 RFC 3339
    Timestamp(#[serde(serialize_with = "serialize_display")] Timestamp),
    /// 時長，序列化為 ISO 8601，例如 `PT1H30M`
    Duration(#[serde(serialize_with = "serialize_display")] SignedDuration),
    /// list
    List(Vec<OwnedValue>),
}

fn serialize_display<T: fmt::Display, S: Serializer>(value: &T, s: S) -> Result<S::Ok, S::Error> {
    s.collect_str(value)
}

impl OwnedValue {
    /// 轉成求值用的值；`ty` 決定整數是否代表 enum 編號。
    pub(crate) fn to_value(&self, ty: &Type) -> Value<'static> {
        match self {
            Self::Bool(v) => Value::Bool(*v),
            Self::Int(v) if matches!(ty, Type::Enum(_)) => {
                Value::Enum(i32::try_from(*v).unwrap_or_default())
            }
            Self::Int(v) => Value::Int(*v),
            Self::UInt(v) => Value::UInt(*v),
            Self::Float(v) => Value::Float(*v),
            Self::String(v) => Value::Str(Cow::Owned(v.clone())),
            Self::Bytes(v) => Value::Bytes(Cow::Owned(v.clone())),
            Self::Timestamp(v) => Value::Timestamp(*v),
            Self::Duration(v) => Value::Duration(*v),
            Self::List(items) => {
                let elem = if let Type::List(elem) = ty { elem } else { ty };
                let items: Vec<_> = items.iter().map(|item| item.to_value(elem)).collect();
                Value::List(ListRef::from_values(items))
            }
        }
    }

    /// 由求值結果轉換。`enumeration` 是值（或 list 元素）所屬的 enum。
    ///
    /// message 與 map 沒有對應的表示，回傳 `None`；型別檢查已排除這種情況。
    pub(crate) fn from_value(
        value: &Value<'_>,
        enumeration: Option<&EnumDef>,
    ) -> Result<Option<Self>, RecordError> {
        Ok(Some(match value {
            Value::Bool(v) => Self::Bool(*v),
            Value::Int(v) => Self::Int(*v),
            Value::UInt(v) => Self::UInt(*v),
            Value::Float(v) => Self::Float(*v),
            Value::Str(v) => Self::String(v.clone().into_owned()),
            Value::Bytes(v) => Self::Bytes(v.clone().into_owned()),
            Value::Timestamp(v) => Self::Timestamp(*v),
            Value::Duration(v) => Self::Duration(*v),
            Value::Enum(number) => Self::String(enum_name(*number, enumeration)),
            Value::List(list) => {
                let mut items = Vec::with_capacity(list.len());
                for item in list.iter() {
                    match Self::from_value(&item?, enumeration)? {
                        Some(item) => items.push(item),
                        None => return Ok(None),
                    }
                }
                Self::List(items)
            }
            Value::Message(_) | Value::Map(_) => return Ok(None),
        }))
    }
}

/// enum 編號的名稱；未知編號以數字表示。
pub(crate) fn enum_name(number: i32, enumeration: Option<&EnumDef>) -> String {
    enumeration
        .and_then(|def| def.name(number))
        .map_or_else(|| number.to_string(), ToOwned::to_owned)
}

/// 型別的預設值。
pub(crate) fn default_value(ty: &Type, schema: &Schema) -> Value<'static> {
    match ty {
        Type::Bool => Value::Bool(false),
        Type::Int => Value::Int(0),
        Type::UInt => Value::UInt(0),
        Type::Float => Value::Float(0.0),
        Type::String => Value::Str(Cow::Borrowed("")),
        Type::Bytes => Value::Bytes(Cow::Borrowed(&[])),
        Type::Timestamp => Value::Timestamp(Timestamp::UNIX_EPOCH),
        Type::Duration => Value::Duration(SignedDuration::ZERO),
        Type::Enum(name) => {
            Value::Enum(schema.enumeration(name).map_or(0, |def| def.default_number()))
        }
        Type::Message(_) => Value::Message(MessageRef::empty()),
        Type::List(_) => Value::List(ListRef::from_values(Vec::new())),
        Type::Map(..) => Value::Map(MapRef::empty()),
    }
}

/// 欄位的預設值，proto2 自訂預設值優先。
pub(crate) fn field_default(field: &FieldDef, schema: &Schema) -> Value<'static> {
    match &field.default {
        Some(custom) => custom.to_value(&field.ty),
        None => default_value(&field.ty, schema),
    }
}

/// 讀取欄位，沒有值時使用 `default`。
pub(crate) fn read_field<'a>(
    message: &MessageRef<'a>,
    field: &'a FieldDef,
    default: &'a Value<'static>,
) -> Result<Value<'a>, RecordError> {
    Ok(message.get(field)?.unwrap_or_else(|| default.borrowed()))
}

/// 可以比較相等與雜湊的純量，用於分組、`unique` 與 `top`。
///
/// `-0.0` 與 `0.0` 相同，所有 NaN 相同。
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Key<'a> {
    Bool(bool),
    Int(i64),
    UInt(u64),
    Float(u64),
    Str(Cow<'a, str>),
    Bytes(Cow<'a, [u8]>),
    Timestamp(Timestamp),
    Duration(SignedDuration),
    Enum(i32),
}

impl<'a> Key<'a> {
    /// 只有純量能當 key。
    pub(crate) fn new(value: &Value<'a>) -> Option<Self> {
        Some(match value {
            Value::Bool(v) => Self::Bool(*v),
            Value::Int(v) => Self::Int(*v),
            Value::UInt(v) => Self::UInt(*v),
            Value::Float(v) if v.is_nan() => Self::Float(f64::NAN.to_bits()),
            // 加上 0.0 會把 -0.0 變成 0.0
            Value::Float(v) => Self::Float((v + 0.0).to_bits()),
            Value::Str(v) => Self::Str(v.clone()),
            Value::Bytes(v) => Self::Bytes(v.clone()),
            Value::Timestamp(v) => Self::Timestamp(*v),
            Value::Duration(v) => Self::Duration(*v),
            Value::Enum(v) => Self::Enum(*v),
            Value::Message(_) | Value::List(_) | Value::Map(_) => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record::testing::{TestRecord, test_schema};

    #[test]
    fn defaults_for_every_type() {
        let schema = test_schema();
        let show = |ty: Type| format!("{:?}", default_value(&ty, schema));
        assert_eq!(show(Type::Bool), "false");
        assert_eq!(show(Type::Int), "0");
        assert_eq!(show(Type::UInt), "0u");
        assert_eq!(show(Type::Float), "0.0");
        assert_eq!(show(Type::String), "\"\"");
        assert_eq!(show(Type::Bytes), "[]");
        assert_eq!(show(Type::Timestamp), "1970-01-01T00:00:00Z");
        assert_eq!(show(Type::Duration), "PT0S");
        assert_eq!(show(Type::enumeration("acme.EventType")), "enum(0)");
        assert_eq!(show(Type::message("acme.Geo")), "(empty message)");
        assert_eq!(show(Type::list(Type::Int)), "[]");
        assert_eq!(show(Type::map(Type::Int, Type::Int)), "map(0 entries)");
    }

    #[test]
    fn unset_fields_read_as_default() {
        let schema = test_schema();
        let event = TestRecord::new("acme.AuditEvent").with("user_id", "u-1");
        let def = schema.message("acme.AuditEvent").unwrap();
        let read = |message: &MessageRef<'_>, name: &str| {
            let field = def.field(name).unwrap();
            let default = field_default(field, schema);
            format!("{:?}", read_field(message, field, &default).unwrap())
        };
        let message = MessageRef::new(&event);
        assert_eq!(read(&message, "user_id"), "\"u-1\"");
        assert_eq!(read(&message, "company_id"), "\"\"");
        assert_eq!(read(&message, "geo"), "(empty message)");
        assert_eq!(read(&MessageRef::empty(), "user_id"), "\"\"");
    }

    #[test]
    fn custom_default_wins() {
        let mut field = FieldDef::new("retries", 1, Type::Int);
        field.default = Some(OwnedValue::Int(3));
        assert!(matches!(field_default(&field, test_schema()), Value::Int(3)));

        let mut field = FieldDef::new("type", 1, Type::enumeration("acme.EventType"));
        field.default = Some(OwnedValue::Int(2));
        assert!(matches!(field_default(&field, test_schema()), Value::Enum(2)));
    }

    #[test]
    fn owned_value_json() {
        let json = |value: OwnedValue| serde_json::to_string(&value).unwrap();
        assert_eq!(json(OwnedValue::Int(4)), "4");
        assert_eq!(json(OwnedValue::String("low".into())), "\"low\"");
        assert_eq!(
            json(OwnedValue::Timestamp("2026-01-02T03:04:05Z".parse().unwrap())),
            "\"2026-01-02T03:04:05Z\""
        );
        assert_eq!(json(OwnedValue::Duration(SignedDuration::from_mins(90))), "\"PT1H30M\"");
        assert_eq!(
            json(OwnedValue::List(vec![OwnedValue::UInt(1), OwnedValue::Bool(true)])),
            "[1,true]"
        );
    }

    #[test]
    fn enums_become_names() {
        let def = test_schema().enumeration("acme.EventType").unwrap();
        let list = Value::List(ListRef::from_values(vec![Value::Enum(3), Value::Enum(99)]));
        assert_eq!(
            OwnedValue::from_value(&list, Some(def)).unwrap().unwrap(),
            OwnedValue::List(vec![
                OwnedValue::String("EXPORT".into()),
                OwnedValue::String("99".into())
            ])
        );
    }

    #[test]
    fn keys_normalize_floats() {
        let key = |v: f64| Key::new(&Value::Float(v)).unwrap();
        assert_eq!(key(0.0), key(-0.0));
        assert_eq!(key(f64::NAN), key(-f64::NAN));
        assert_ne!(key(1.0), key(2.0));
        assert!(Key::new(&Value::Message(MessageRef::empty())).is_none());
    }

    #[test]
    fn values_cross_threads() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<Value<'static>>();
    }
}
