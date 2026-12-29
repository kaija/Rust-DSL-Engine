//! 單元測試用的資料後端，不依賴 protobuf。

use std::{borrow::Cow, collections::HashMap, sync::OnceLock};

use super::{ListAccess, MapAccess, Record, RecordError};
use crate::{
    schema::{FieldDef, Schema, Type},
    value::{Key, ListRef, MapRef, MessageRef, OwnedValue, Value},
};

/// 與 `tests/fixtures/acme.proto` 等價的 schema。
pub(crate) fn test_schema() -> &'static Schema {
    static SCHEMA: OnceLock<Schema> = OnceLock::new();
    SCHEMA.get_or_init(|| {
        let field = |name, number, ty| FieldDef::new(name, number, ty);
        let string_map = |key| Type::map(key, Type::String);
        Schema::builder()
            .enumeration(
                "acme.EventType",
                &[("EVENT_TYPE_UNSPECIFIED", 0), ("LOGIN_OK", 1), ("LOGIN_FAIL", 2), ("EXPORT", 3)],
            )
            .message(
                "acme.Geo",
                vec![field("country", 1, Type::String), field("city", 2, Type::String)],
            )
            .message(
                "acme.AuditEvent",
                vec![
                    field("company_id", 1, Type::String),
                    field("user_id", 2, Type::String),
                    field("type", 3, Type::enumeration("acme.EventType")),
                    field("ts", 4, Type::Timestamp).with_presence(),
                    field("geo", 5, Type::message("acme.Geo")).with_presence(),
                    field("params", 6, string_map(Type::String)),
                    field("score", 7, Type::Int).with_presence(),
                    field("bytes_out", 8, Type::UInt),
                    field("elapsed", 9, Type::Duration).with_presence(),
                    field("note", 10, Type::String).with_presence(),
                    field("codes", 11, string_map(Type::Int)),
                ],
            )
            .message(
                "acme.Item",
                vec![
                    field("sku", 1, Type::String),
                    field("qty", 2, Type::Int),
                    field("price", 3, Type::Float),
                ],
            )
            .message(
                "acme.Order",
                vec![
                    field("company_id", 1, Type::String),
                    field("user_id", 2, Type::String),
                    field("ts", 3, Type::Timestamp).with_presence(),
                    field("amount", 4, Type::Float),
                    field("country", 5, Type::String),
                    field("items", 6, Type::list(Type::message("acme.Item"))),
                    field("card", 7, Type::String).with_presence(),
                    field("points", 8, Type::Int).with_presence(),
                ],
            )
            .message("acme.Ping", vec![field("host", 1, Type::String)])
            .root("acme.AuditEvent")
            .root("acme.Order")
            .root("acme.Ping")
            .build()
            .unwrap()
    })
}

#[derive(Clone, Debug)]
pub(crate) enum TestValue {
    Scalar(OwnedValue),
    Enum(i32),
    Message(TestRecord),
    List(TestList),
    Map(TestMap),
}

#[derive(Clone, Debug)]
pub(crate) struct TestList(Vec<TestValue>);

#[derive(Clone, Debug)]
pub(crate) struct TestMap(HashMap<Key<'static>, TestValue>);

/// 以欄位編號存值的 record。
#[derive(Clone, Debug)]
pub(crate) struct TestRecord {
    type_name: String,
    fields: HashMap<u32, TestValue>,
}

impl TestRecord {
    pub(crate) fn new(type_name: &str) -> Self {
        Self { type_name: type_name.to_owned(), fields: HashMap::new() }
    }

    /// 依 [`test_schema`] 的欄位名稱設值；enum 欄位可以給成員名稱。
    pub(crate) fn with(self, name: &str, value: impl Into<TestValue>) -> Self {
        let field = test_schema().message(&self.type_name).unwrap().field(name).unwrap();
        let value = match (&field.ty, value.into()) {
            (Type::Enum(ty), TestValue::Scalar(OwnedValue::String(member))) => {
                TestValue::Enum(test_schema().enumeration(ty).unwrap().number(&member).unwrap())
            }
            (Type::Timestamp, TestValue::Scalar(OwnedValue::String(text))) => {
                TestValue::Scalar(OwnedValue::Timestamp(text.parse().unwrap()))
            }
            (_, value) => value,
        };
        self.with_number(field.number, value)
    }

    /// 直接以編號設值，用來模擬與 schema 不符的資料。
    pub(crate) fn with_number(mut self, number: u32, value: impl Into<TestValue>) -> Self {
        self.fields.insert(number, value.into());
        self
    }
}

macro_rules! scalar {
    ($($from:ty => $variant:ident),*) => {$(
        impl From<$from> for TestValue {
            fn from(value: $from) -> Self {
                Self::Scalar(OwnedValue::$variant(value.into()))
            }
        }
    )*};
}
scalar!(bool => Bool, i32 => Int, i64 => Int, u64 => UInt, f64 => Float, &str => String,
    jiff::Timestamp => Timestamp, jiff::SignedDuration => Duration);

impl From<TestRecord> for TestValue {
    fn from(value: TestRecord) -> Self {
        Self::Message(value)
    }
}

impl<T: Into<TestValue>> From<Vec<T>> for TestValue {
    fn from(values: Vec<T>) -> Self {
        Self::List(TestList(values.into_iter().map(Into::into).collect()))
    }
}

impl<K: Into<TestValue>, V: Into<TestValue>, const N: usize> From<[(K, V); N]> for TestValue {
    fn from(entries: [(K, V); N]) -> Self {
        Self::map(entries)
    }
}

impl TestValue {
    pub(crate) fn map<K: Into<Self>, V: Into<Self>>(
        entries: impl IntoIterator<Item = (K, V)>,
    ) -> Self {
        let entry = |(key, value): (K, V)| {
            let Self::Scalar(key) = key.into() else { panic!("map key must be a scalar") };
            (Key::new(&key.to_value(&Type::Bool)).unwrap(), value.into())
        };
        Self::Map(TestMap(entries.into_iter().map(entry).collect()))
    }

    fn is_default(&self) -> bool {
        match self {
            Self::Scalar(OwnedValue::Bool(v)) => !v,
            Self::Scalar(OwnedValue::Int(v)) => *v == 0,
            Self::Scalar(OwnedValue::UInt(v)) => *v == 0,
            Self::Scalar(OwnedValue::Float(v)) => *v == 0.0,
            Self::Scalar(OwnedValue::String(v)) => v.is_empty(),
            Self::Enum(v) => *v == 0,
            Self::List(v) => v.0.is_empty(),
            Self::Map(v) => v.0.is_empty(),
            _ => false,
        }
    }

    fn view<'a>(&'a self, location: &str, ty: &'a Type) -> Result<Value<'a>, RecordError> {
        let value = match (self, ty) {
            (Self::Scalar(OwnedValue::String(v)), _) => Value::Str(Cow::Borrowed(v)),
            (Self::Scalar(v), _) => v.to_value(&Type::Bool),
            (Self::Enum(v), _) => Value::Enum(*v),
            (Self::Message(v), _) => Value::Message(MessageRef::new(v)),
            (Self::List(v), Type::List(elem)) => return Ok(Value::List(ListRef::new(v, elem))),
            (Self::Map(v), Type::Map(_, value)) => return Ok(Value::Map(MapRef::new(v, value))),
            _ => return Err(RecordError::new(location, ty, "another kind of value")),
        };
        if value.matches(ty) {
            Ok(value)
        } else {
            Err(RecordError::new(location, ty, format!("{value:?}")))
        }
    }
}

impl Record for TestRecord {
    fn type_name(&self) -> Cow<'_, str> {
        Cow::Borrowed(&self.type_name)
    }

    fn get<'a>(&'a self, field: &'a FieldDef) -> Result<Option<Value<'a>>, RecordError> {
        match self.fields.get(&field.number) {
            Some(value) if field.has_presence || !value.is_default() => {
                value.view(&field.name, &field.ty).map(Some)
            }
            _ => Ok(None),
        }
    }
}

impl ListAccess for TestList {
    fn len(&self) -> usize {
        self.0.len()
    }

    fn get<'a>(&'a self, index: usize, elem: &'a Type) -> Result<Option<Value<'a>>, RecordError> {
        self.0.get(index).map(|value| value.view("list element", elem)).transpose()
    }
}

impl MapAccess for TestMap {
    fn len(&self) -> usize {
        self.0.len()
    }

    fn get<'a>(
        &'a self,
        key: &Value<'_>,
        value: &'a Type,
    ) -> Result<Option<Value<'a>>, RecordError> {
        let found = Key::new(key).and_then(|key| {
            self.0.iter().find(|(candidate, _)| **candidate == key).map(|(_, value)| value)
        });
        found.map(|found| found.view("map value", value)).transpose()
    }
}

#[test]
fn nested_values_through_trait_objects() {
    let item = |sku: &str| TestRecord::new("acme.Item").with("sku", sku);
    let order = TestRecord::new("acme.Order").with("items", vec![item("A"), item("B")]);
    let event = TestRecord::new("acme.AuditEvent")
        .with("geo", TestRecord::new("acme.Geo").with("country", "TW"))
        .with("params", [("utm", "x")])
        .with("codes", [(7, "seven")]);
    let field = |message: &str, name: &str| {
        test_schema().message(message).unwrap().field(name).unwrap().as_ref()
    };

    let event: &dyn Record = &event;
    let Some(Value::Message(geo)) = event.get(field("acme.AuditEvent", "geo")).unwrap() else {
        panic!("geo is set");
    };
    assert_eq!(format!("{:?}", geo.get(field("acme.Geo", "country")).unwrap()), "Some(\"TW\")");

    let Some(Value::Map(params)) = event.get(field("acme.AuditEvent", "params")).unwrap() else {
        panic!("params is set");
    };
    let get = |key: &'static str| params.get(&Value::Str(key.into())).unwrap();
    assert_eq!(format!("{:?} {:?}", get("utm"), get("nope")), "Some(\"x\") None");

    let order: &dyn Record = &order;
    let Some(Value::List(items)) = order.get(field("acme.Order", "items")).unwrap() else {
        panic!("items is set");
    };
    let Some(Value::Message(second)) = items.get(1).unwrap() else { panic!("two items") };
    assert_eq!(format!("{:?}", second.get(field("acme.Item", "sku")).unwrap()), "Some(\"B\")");
    assert!(items.get(2).unwrap().is_none());
}
