//! prost-reflect 後端。

mod pools;

use std::{
    borrow::Cow,
    collections::{BTreeSet, HashMap},
    num::NonZero,
    sync::{Arc, LazyLock},
    thread,
};

use jiff::{SignedDuration, Timestamp};
use prost_reflect::{
    DescriptorPool, DynamicMessage, EnumDescriptor, FieldDescriptor, Kind, MapKey,
    MessageDescriptor, ReflectMessage, Value as Proto,
};

pub(crate) use self::pools::DecodePools;
use super::{ListAccess, MapAccess, Record, RecordError};
use crate::{
    engine::RuleSet,
    schema::{FieldDef, Opaque, Schema, SchemaBuilder, SchemaError, Type},
    value::{ListRef, MapRef, MessageRef, OwnedValue, Value},
};

impl Schema {
    /// 由 descriptor 建立。
    ///
    /// `roots` 是可以當作 batch 的型別；它們引用到的型別會自動納入。
    pub fn from_descriptor_pool(pool: DescriptorPool, roots: &[&str]) -> Result<Self, SchemaError> {
        let mut collector = Collector { builder: Self::builder(), seen: BTreeSet::new() };
        for root in roots {
            let descriptor = pool
                .get_message_by_name(root)
                .ok_or_else(|| SchemaError::UnknownRoot((*root).to_owned()))?;
            collector.add_message(&descriptor);
            collector.builder = collector.builder.root(root);
        }
        let mut schema = collector.builder.build()?;
        let threads = thread::available_parallelism().map_or(1, NonZero::get);
        schema.pools = Some(Opaque(Arc::new(DecodePools::new(pool, &schema, threads))));
        Ok(schema)
    }
}

/// 解碼 message 失敗。
#[derive(Clone, Debug, thiserror::Error)]
#[non_exhaustive]
pub enum DecodeError {
    /// schema 不是由 [`Schema::from_descriptor_pool`] 建立
    #[error("schema was not created from a descriptor pool")]
    NoDescriptorPool,
    /// 型別不是 schema 的 root type
    #[error("{0} is not a registered message type")]
    UnknownMessageType(String),
    /// 內容不是合法的 message
    #[error("cannot decode {type_name}: {source}")]
    Malformed {
        /// 要解碼的型別
        type_name: String,
        /// prost 回報的原因
        source: prost::DecodeError,
    },
}

impl RuleSet {
    /// 用這份規則集的 schema 解碼一個 root type 的 message。
    ///
    /// 用同一份 [`RuleSet`] 解碼並求值，就不會受到 schema 更新影響。
    ///
    /// 每個執行緒各用一份 descriptor，同時解碼才不會互相等待。執行緒第一次解碼時會建立自己的一份，
    /// 只包含 root type 引用到的 proto 檔，最多和 CPU 核心數一樣多份。型別引用到
    /// `google.protobuf.Any` 或有 extension 時，仍共用傳入的 `DescriptorPool`。
    ///
    /// `DynamicMessage` 的 `==` 也會比較 descriptor 是不是同一份，所以不同執行緒解碼的 message，
    /// 或自己用原本的 `DescriptorPool` 建立的 message，內容相同也不相等。
    pub fn decode(&self, type_name: &str, bytes: &[u8]) -> Result<DynamicMessage, DecodeError> {
        let schema = &self.env.schema;
        let Opaque(pools) = schema.pools.as_ref().ok_or(DecodeError::NoDescriptorPool)?;
        let descriptor = schema
            .roots()
            .any(|root| root == type_name)
            .then(|| pools.current().get_message_by_name(type_name))
            .flatten()
            .ok_or_else(|| DecodeError::UnknownMessageType(type_name.to_owned()))?;
        DynamicMessage::decode(descriptor, bytes)
            .map_err(|source| DecodeError::Malformed { type_name: type_name.to_owned(), source })
    }
}

struct Collector {
    builder: SchemaBuilder,
    seen: BTreeSet<String>,
}

impl Collector {
    fn add_message(&mut self, root: &MessageDescriptor) {
        let mut pending = vec![root.clone()];
        while let Some(message) = pending.pop() {
            if !self.seen.insert(message.full_name().to_owned()) {
                continue;
            }
            let fields = message.fields().map(|field| self.field(&field, &mut pending)).collect();
            let builder = std::mem::take(&mut self.builder);
            self.builder = builder.message(message.full_name(), fields);
        }
    }

    fn add_enum(&mut self, descriptor: &EnumDescriptor) {
        if !self.seen.insert(descriptor.full_name().to_owned()) {
            return;
        }
        // 預設成員要排在第一個
        let default = descriptor.default_value();
        let mut values = vec![(default.name().to_owned(), default.number())];
        values.extend(
            descriptor
                .values()
                .filter(|value| value.name() != default.name())
                .map(|value| (value.name().to_owned(), value.number())),
        );
        let values: Vec<_> = values.iter().map(|(name, number)| (name.as_str(), *number)).collect();
        let builder = std::mem::take(&mut self.builder);
        self.builder = builder.enumeration(descriptor.full_name(), &values);
    }

    fn field(&mut self, field: &FieldDescriptor, pending: &mut Vec<MessageDescriptor>) -> FieldDef {
        let ty = match field.kind() {
            Kind::Message(entry) if field.is_map() => Type::map(
                self.kind(&entry.map_entry_key_field().kind(), pending),
                self.kind(&entry.map_entry_value_field().kind(), pending),
            ),
            kind if field.is_list() => Type::list(self.kind(&kind, pending)),
            kind => self.kind(&kind, pending),
        };
        let custom_default = field.field_descriptor_proto().default_value.is_some();
        FieldDef {
            name: field.name().into(),
            number: field.number(),
            ty,
            has_presence: field.supports_presence(),
            default: custom_default.then(|| scalar_to_owned(&field.default_value())).flatten(),
            descriptor: Some(Opaque(field.clone())),
        }
    }

    fn kind(&mut self, kind: &Kind, pending: &mut Vec<MessageDescriptor>) -> Type {
        match kind {
            Kind::Bool => Type::Bool,
            Kind::Int32
            | Kind::Int64
            | Kind::Sint32
            | Kind::Sint64
            | Kind::Sfixed32
            | Kind::Sfixed64 => Type::Int,
            Kind::Uint32 | Kind::Uint64 | Kind::Fixed32 | Kind::Fixed64 => Type::UInt,
            Kind::Float | Kind::Double => Type::Float,
            Kind::String => Type::String,
            Kind::Bytes => Type::Bytes,
            Kind::Enum(descriptor) => {
                self.add_enum(descriptor);
                Type::enumeration(descriptor.full_name())
            }
            Kind::Message(message) => well_known(message.full_name()).unwrap_or_else(|| {
                pending.push(message.clone());
                Type::message(message.full_name())
            }),
        }
    }
}

/// 有特別對應的 `google.protobuf` 型別。
fn well_known(full_name: &str) -> Option<Type> {
    Some(match full_name.strip_prefix("google.protobuf.")? {
        "Timestamp" => Type::Timestamp,
        "Duration" => Type::Duration,
        "BoolValue" => Type::Bool,
        "Int32Value" | "Int64Value" => Type::Int,
        "UInt32Value" | "UInt64Value" => Type::UInt,
        "FloatValue" | "DoubleValue" => Type::Float,
        "StringValue" => Type::String,
        "BytesValue" => Type::Bytes,
        _ => return None,
    })
}

fn scalar_to_owned(value: &Proto) -> Option<OwnedValue> {
    Some(match value {
        Proto::Bool(v) => OwnedValue::Bool(*v),
        Proto::I32(v) | Proto::EnumNumber(v) => OwnedValue::Int(i64::from(*v)),
        Proto::I64(v) => OwnedValue::Int(*v),
        Proto::U32(v) => OwnedValue::UInt(u64::from(*v)),
        Proto::U64(v) => OwnedValue::UInt(*v),
        Proto::F32(v) => OwnedValue::Float(f64::from(*v)),
        Proto::F64(v) => OwnedValue::Float(*v),
        Proto::String(v) => OwnedValue::String(v.clone()),
        Proto::Bytes(v) => OwnedValue::Bytes(v.to_vec()),
        Proto::Message(_) | Proto::List(_) | Proto::Map(_) => return None,
    })
}

impl Record for DynamicMessage {
    fn type_name(&self) -> Cow<'_, str> {
        Cow::Owned(self.descriptor().full_name().to_owned())
    }

    fn is_type(&self, name: &str) -> bool {
        self.descriptor().full_name() == name
    }

    fn get<'a>(&'a self, field: &'a FieldDef) -> Result<Option<Value<'a>>, RecordError> {
        set_field(self, field.number, field.descriptor.as_ref().map(|field| &field.0))
            .map(|value| view(&field.name, &field.ty, value))
            .transpose()
    }
}

impl ListAccess for Vec<Proto> {
    fn len(&self) -> usize {
        self.len()
    }

    fn get<'a>(&'a self, index: usize, elem: &'a Type) -> Result<Option<Value<'a>>, RecordError> {
        // 寫成 `self.get(index)` 會指到這個 trait 方法自己
        <[Proto]>::get(self, index).map(|value| view("list element", elem, value)).transpose()
    }
}

impl MapAccess for HashMap<MapKey, Proto> {
    fn len(&self) -> usize {
        self.len()
    }

    fn get<'a>(
        &'a self,
        key: &Value<'_>,
        value: &'a Type,
    ) -> Result<Option<Value<'a>>, RecordError> {
        // Type 不分 32 與 64 位元，兩種寬度都要試
        let found = match key {
            Value::Bool(v) => self.get(&MapKey::Bool(*v)),
            Value::Str(v) => self.get(&MapKey::String(v.clone().into_owned())),
            Value::Int(v) => self
                .get(&MapKey::I64(*v))
                .or_else(|| i32::try_from(*v).ok().and_then(|v| self.get(&MapKey::I32(v)))),
            Value::UInt(v) => self
                .get(&MapKey::U64(*v))
                .or_else(|| u32::try_from(*v).ok().and_then(|v| self.get(&MapKey::U32(v)))),
            _ => None,
        };
        found.map(|found| view("map value", value, found)).transpose()
    }
}

/// 已設定的欄位。
///
/// 複製任何 descriptor 都會改動整個 `DescriptorPool` 共用的引用計數，多個執行緒同時求值時
/// 會互相等待，比單執行緒還慢。`*_by_number` 每次都會複製，所以盡量傳入 `known`。
///
/// message 可能是用舊 schema 解碼的，`known` 不一定屬於它的型別。prost-reflect 只用編號找值，
/// 因此仍然讀得到；presence 以 `known` 為準，是不是預設值則看實際存的值。
fn set_field<'a>(
    message: &'a DynamicMessage,
    number: u32,
    known: Option<&FieldDescriptor>,
) -> Option<&'a Proto> {
    let Some(field) = known else {
        return set_field(message, number, Some(&message.descriptor().get_field(number)?));
    };
    let has_presence = field.supports_presence();
    // 沒有值時 `get_field` 會建立預設值，子 message 的預設值要複製 descriptor
    if has_presence && !message.has_field(field) {
        return None;
    }
    match message.get_field(field) {
        // 不用 `has_field` 檢查預設值：enum 欄位會因此複製 descriptor
        Cow::Borrowed(value) if has_presence || !is_default(value) => Some(value),
        _ => None,
    }
}

/// 是否為沒有 presence 的欄位的預設值。這種 enum 欄位的預設成員編號一定是 0。
fn is_default(value: &Proto) -> bool {
    match value {
        Proto::Bool(v) => !v,
        Proto::I32(v) | Proto::EnumNumber(v) => *v == 0,
        Proto::I64(v) => *v == 0,
        Proto::U32(v) => *v == 0,
        Proto::U64(v) => *v == 0,
        Proto::F32(v) => *v == 0.0,
        Proto::F64(v) => *v == 0.0,
        Proto::String(v) => v.is_empty(),
        Proto::Bytes(v) => v.is_empty(),
        Proto::List(v) => v.is_empty(),
        Proto::Map(v) => v.is_empty(),
        Proto::Message(_) => false,
    }
}

fn view<'a>(location: &str, ty: &'a Type, value: &'a Proto) -> Result<Value<'a>, RecordError> {
    let mismatch = || RecordError::new(location, ty, describe(value));
    Ok(match (ty, value) {
        (Type::Bool, Proto::Bool(v)) => Value::Bool(*v),
        (Type::Int, Proto::I32(v)) => Value::Int(i64::from(*v)),
        (Type::Int, Proto::I64(v)) => Value::Int(*v),
        (Type::UInt, Proto::U32(v)) => Value::UInt(u64::from(*v)),
        (Type::UInt, Proto::U64(v)) => Value::UInt(*v),
        (Type::Float, Proto::F32(v)) => Value::Float(f64::from(*v)),
        (Type::Float, Proto::F64(v)) => Value::Float(*v),
        (Type::String, Proto::String(v)) => Value::Str(Cow::Borrowed(v)),
        (Type::Bytes, Proto::Bytes(v)) => Value::Bytes(Cow::Borrowed(v)),
        (Type::Enum(_), Proto::EnumNumber(v)) => Value::Enum(*v),
        (Type::List(elem), Proto::List(v)) => Value::List(ListRef::new(v, elem)),
        (Type::Map(_, elem), Proto::Map(v)) => Value::Map(MapRef::new(v, elem)),
        (Type::Message(name), Proto::Message(v)) if v.is_type(name) => {
            Value::Message(MessageRef::new(v))
        }
        (Type::Timestamp, Proto::Message(v)) if v.is_type("google.protobuf.Timestamp") => {
            let (seconds, nanos) = seconds_and_nanos(v);
            Value::Timestamp(Timestamp::new(seconds, nanos).map_err(|_| mismatch())?)
        }
        (Type::Duration, Proto::Message(v)) if v.is_type("google.protobuf.Duration") => {
            let (seconds, nanos) = seconds_and_nanos(v);
            // SignedDuration::new 遇到進位溢位會 panic，先排除不合法的 nanos
            if nanos.unsigned_abs() >= 1_000_000_000 {
                return Err(mismatch());
            }
            Value::Duration(SignedDuration::new(seconds, nanos))
        }
        (_, Proto::Message(v)) if well_known(v.descriptor().full_name()).as_ref() == Some(ty) => {
            // 包裝型別：外層有設定就算有值，內層未設定代表預設值
            match well_known_part(v, 1) {
                Some(inner) => view(location, ty, inner)?,
                None => scalar_default(ty).ok_or_else(mismatch)?,
            }
        }
        _ => return Err(mismatch()),
    })
}

fn seconds_and_nanos(message: &DynamicMessage) -> (i64, i32) {
    let seconds = well_known_part(message, 1).and_then(Proto::as_i64).unwrap_or(0);
    let nanos = well_known_part(message, 2).and_then(Proto::as_i32).unwrap_or(0);
    (seconds, nanos)
}

/// 讀取 [`well_known`] 型別的欄位：1 是 `seconds` 或包裝型別的 `value`，2 是 `nanos`。
///
/// 都沒有 presence，讀取又只看編號，所以共用 `Timestamp` 的 descriptor。
fn well_known_part(message: &DynamicMessage, number: u32) -> Option<&Proto> {
    static PARTS: LazyLock<Vec<FieldDescriptor>> = LazyLock::new(|| {
        let timestamp = DescriptorPool::global().get_message_by_name("google.protobuf.Timestamp");
        timestamp.iter().flat_map(MessageDescriptor::fields).collect()
    });
    set_field(message, number, PARTS.iter().find(|part| part.number() == number))
}

fn scalar_default(ty: &Type) -> Option<Value<'static>> {
    Some(match ty {
        Type::Bool => Value::Bool(false),
        Type::Int => Value::Int(0),
        Type::UInt => Value::UInt(0),
        Type::Float => Value::Float(0.0),
        Type::String => Value::Str(Cow::Borrowed("")),
        Type::Bytes => Value::Bytes(Cow::Borrowed(&[])),
        _ => return None,
    })
}

/// 只描述種類，不帶出資料內容。
fn describe(value: &Proto) -> String {
    match value {
        Proto::Bool(_) => "bool".into(),
        Proto::I32(_) | Proto::I64(_) => "int".into(),
        Proto::U32(_) | Proto::U64(_) => "uint".into(),
        Proto::F32(_) | Proto::F64(_) => "float".into(),
        Proto::String(_) => "string".into(),
        Proto::Bytes(_) => "bytes".into(),
        Proto::EnumNumber(_) => "enum".into(),
        Proto::Message(message) => match well_known(&message.type_name()) {
            Some(Type::Timestamp | Type::Duration) => {
                format!("{} out of range", message.type_name())
            }
            _ => message.type_name().into_owned(),
        },
        Proto::List(_) => "list".into(),
        Proto::Map(_) => "map".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record::testing::test_schema;

    /// `TestRecord` 的 schema 必須與 fixture proto 完全一致。
    #[test]
    fn matches_test_schema() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");
        let files = protox::compile(["acme.proto"], [dir]).unwrap();
        let pool = DescriptorPool::from_file_descriptor_set(files).unwrap();
        let expected = test_schema();
        let roots: Vec<_> = expected.roots().collect();
        let actual = Schema::from_descriptor_pool(pool, &roots).unwrap();

        for name in ["acme.AuditEvent", "acme.Order", "acme.Ping", "acme.Geo", "acme.Item"] {
            let fields = |schema: &Schema| {
                let mut fields: Vec<_> = schema
                    .message(name)
                    .unwrap()
                    .fields()
                    .map(|f| (f.number, f.name.to_string(), f.ty.clone(), f.has_presence))
                    .collect();
                fields.sort_by_key(|field| field.0);
                fields
            };
            assert_eq!(fields(&actual), fields(expected), "{name}");
        }
        let names = |schema: &Schema| -> Vec<String> {
            let def = schema.enumeration("acme.EventType").unwrap();
            def.names().map(ToOwned::to_owned).collect()
        };
        assert_eq!(names(&actual), names(expected));
    }
}
