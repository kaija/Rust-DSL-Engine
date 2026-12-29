//! prost-reflect 後端的欄位讀取語意。
#![allow(clippy::unwrap_used)]

mod common;

use common::{audit, order, pool};
use prost_reflect::{DescriptorPool, DynamicMessage, Value as Proto};
use protorule::{FieldDef, Record, Schema, SchemaError, Type, Value};

fn schema() -> Schema {
    Schema::from_descriptor_pool(pool(), &["acme.AuditEvent", "acme.Order"]).unwrap()
}

fn read(record: &DynamicMessage, field: &str) -> String {
    let schema = schema();
    let field = schema.message(&record.type_name()).unwrap().field(field).unwrap().clone();
    match record.get(&field) {
        Ok(Some(value)) => format!("{value:?}"),
        Ok(None) => "unset".into(),
        Err(error) => format!("error: {error}"),
    }
}

#[test]
fn presence() {
    assert_eq!(read(&audit("{}"), "score"), "unset");
    assert_eq!(read(&audit(r#"{"score": 0}"#), "score"), "0");
    assert_eq!(read(&audit(r#"{"score": 5}"#), "score"), "5");
    assert_eq!(read(&audit(r#"{"bytesOut": "0"}"#), "bytes_out"), "unset");
    assert_eq!(read(&audit("{}"), "geo"), "unset");
    assert_eq!(read(&audit(r#"{"geo": {}}"#), "geo"), "acme.Geo");
    assert_eq!(read(&audit("{}"), "note"), "unset");
    assert_eq!(read(&audit(r#"{"note": ""}"#), "note"), "\"\"");
    assert_eq!(read(&audit(r#"{"note": "hi"}"#), "note"), "\"hi\"");

    let paid_with_points = order(r#"{"points": "0"}"#);
    assert_eq!(read(&paid_with_points, "points"), "0");
    assert_eq!(read(&paid_with_points, "card"), "unset");
}

#[test]
fn well_known_types_and_enums() {
    let event = audit(r#"{"ts": "2026-01-02T03:04:05Z", "elapsed": "1.5s", "type": "EXPORT"}"#);
    assert_eq!(read(&event, "ts"), "2026-01-02T03:04:05Z");
    assert_eq!(read(&event, "elapsed"), "PT1.5S");
    assert_eq!(read(&event, "type"), "enum(3)");
}

#[test]
fn map_keys_of_both_widths() {
    let event = audit(r#"{"params": {"utm": "x"}, "codes": {"1": "one", "-2": "minus two"}}"#);
    let schema = schema();
    let def = schema.message("acme.AuditEvent").unwrap();
    let get = |field: &str, key: Value<'_>| {
        let Some(Value::Map(map)) = event.get(def.field(field).unwrap()).unwrap() else {
            panic!("{field} is set");
        };
        format!("{:?}", map.get(&key).unwrap())
    };
    assert_eq!(get("params", Value::Str("utm".into())), "Some(\"x\")");
    assert_eq!(get("params", Value::Str("nope".into())), "None");
    assert_eq!(get("codes", Value::Int(1)), "Some(\"one\")");
    assert_eq!(get("codes", Value::Int(-2)), "Some(\"minus two\")");
    assert_eq!(get("codes", Value::Int(i64::MAX)), "None");
}

#[test]
fn repeated_messages() {
    let order = order(r#"{"items": [{"sku": "A"}, {"sku": "B", "qty": 2}]}"#);
    assert_eq!(read(&order, "items"), "[acme.Item, acme.Item]");
}

#[test]
fn schema_drift_is_an_error() {
    let event = audit(r#"{"userId": "secret-value"}"#);
    let error = event.get(&FieldDef::new("user_id", 2, Type::Int)).unwrap_err();
    assert_eq!(error.to_string(), "user_id: expected int, found string");
}

#[test]
fn out_of_range_time_is_an_error() {
    let time = |type_name: &str, seconds: i64, nanos: i32| {
        let descriptor = pool().get_message_by_name(type_name).unwrap();
        let mut message = DynamicMessage::new(descriptor);
        message.set_field_by_name("seconds", Proto::I64(seconds));
        message.set_field_by_name("nanos", Proto::I32(nanos));
        Proto::Message(message)
    };
    let mut event = audit("{}");
    event.set_field_by_name("ts", time("google.protobuf.Timestamp", i64::MAX, 0));
    event.set_field_by_name("elapsed", time("google.protobuf.Duration", i64::MAX, i32::MAX));
    assert!(read(&event, "ts").starts_with("error: ts: expected timestamp"));
    assert!(read(&event, "elapsed").starts_with("error: elapsed: expected duration"));
}

#[test]
fn proto2_defaults_and_wrappers_in_lists() {
    let source = r#"
        syntax = "proto2";
        package t;
        import "google/protobuf/wrappers.proto";
        enum Level { LOW = 5; HIGH = 1; }
        message M {
          optional int32 retries = 1 [default = 3];
          optional Level level = 2 [default = HIGH];
          optional Level plain = 3;
          repeated google.protobuf.Int32Value numbers = 4;
          optional M child = 5;
        }
    "#;
    let dir = std::env::temp_dir().join(format!("protorule-proto2-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("t.proto"), source).unwrap();
    let files = protox::compile(["t.proto"], [&dir]).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    let pool = DescriptorPool::from_file_descriptor_set(files).unwrap();
    let schema = Schema::from_descriptor_pool(pool.clone(), &["t.M"]).unwrap();
    let def = schema.message("t.M").unwrap();

    let default = |field: &str| format!("{:?}", def.field(field).unwrap().default);
    assert_eq!(default("retries"), "Some(Int(3))");
    assert_eq!(default("level"), "Some(Int(1))");
    assert_eq!(default("plain"), "None");
    assert_eq!(schema.enumeration("t.Level").unwrap().default_number(), 5);

    let json = r#"{"numbers": [7, 0]}"#;
    let mut json = serde_json::Deserializer::from_str(json);
    let message =
        DynamicMessage::deserialize(pool.get_message_by_name("t.M").unwrap(), &mut json).unwrap();
    let numbers = message.get(def.field("numbers").unwrap()).unwrap().unwrap();
    assert_eq!(format!("{numbers:?}"), "[7, 0]");
}

#[test]
fn unknown_root() {
    let error = Schema::from_descriptor_pool(pool(), &["acme.Nope"]).unwrap_err();
    assert_eq!(error, SchemaError::UnknownRoot("acme.Nope".into()));
}
