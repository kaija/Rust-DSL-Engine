//! prost-reflect 後端的欄位讀取語意。
#![allow(clippy::unwrap_used)]

mod common;

use std::thread;

use common::{audit, message_from, order, pool, pool_types, schema_types};
use prost_reflect::{
    DescriptorPool, DynamicMessage, FieldDescriptor, Kind, MapKey, ReflectMessage, Value as Proto,
    prost::Message,
};
use protorule::{Engine, Env, FieldDef, Record, Schema, SchemaError, Type, Value};

fn schema() -> Schema {
    Schema::from_descriptor_pool(pool(), &["acme.AuditEvent", "acme.Order"]).unwrap()
}

fn read(record: &DynamicMessage, field: &str) -> String {
    read_as(&schema(), record, field)
}

fn read_as(schema: &Schema, record: &DynamicMessage, field: &str) -> String {
    show(record, schema.message(&record.type_name()).unwrap().field(field).unwrap())
}

fn show(record: &DynamicMessage, field: &FieldDef) -> String {
    match record.get(field) {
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

/// 把 proto 原始碼編譯成 descriptor。`name` 要和其他測試不同。
fn compile(name: &str, source: &str) -> DescriptorPool {
    let dir = std::env::temp_dir().join(format!("protorule-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("t.proto"), source).unwrap();
    let files = protox::compile(["t.proto"], [&dir]).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    DescriptorPool::from_file_descriptor_set(files).unwrap()
}

/// 不是預設值的內容。
fn sample(kind: &Kind) -> Proto {
    match kind {
        Kind::Bool => Proto::Bool(true),
        Kind::Int32 | Kind::Sint32 | Kind::Sfixed32 => Proto::I32(-7),
        Kind::Int64 | Kind::Sint64 | Kind::Sfixed64 => Proto::I64(-7),
        Kind::Uint32 | Kind::Fixed32 => Proto::U32(7),
        Kind::Uint64 | Kind::Fixed64 => Proto::U64(7),
        Kind::Float => Proto::F32(0.5),
        Kind::Double => Proto::F64(0.5),
        Kind::String => Proto::String("x".into()),
        Kind::Bytes => Proto::Bytes(vec![7].into()),
        Kind::Enum(values) => {
            Proto::EnumNumber(values.values().map(|value| value.number()).max().unwrap())
        }
        Kind::Message(_) => kind.default_value(),
    }
}

fn sample_key(kind: &Kind) -> MapKey {
    match sample(kind) {
        Proto::Bool(v) => MapKey::Bool(v),
        Proto::I32(v) => MapKey::I32(v),
        Proto::I64(v) => MapKey::I64(v),
        Proto::U32(v) => MapKey::U32(v),
        Proto::U64(v) => MapKey::U64(v),
        Proto::String(v) => MapKey::String(v),
        other => panic!("{other:?} is not a map key"),
    }
}

/// 要試的內容：預設值、其他值，以及浮點數的負零。
fn contents(field: &FieldDescriptor) -> Vec<Proto> {
    let other = match field.kind() {
        Kind::Message(entry) if field.is_map() => {
            let key = sample_key(&entry.map_entry_key_field().kind());
            let value = sample(&entry.map_entry_value_field().kind());
            Proto::Map([(key, value)].into())
        }
        kind if field.is_list() => Proto::List(vec![sample(&kind)]),
        kind => sample(&kind),
    };
    let negative_zero = match other {
        Proto::F32(_) => Some(Proto::F32(-0.0)),
        Proto::F64(_) => Some(Proto::F64(-0.0)),
        _ => None,
    };
    [field.default_value(), other].into_iter().chain(negative_zero).collect()
}

#[test]
fn every_field_type_agrees_with_prost_reflect() {
    let schema = schema_types();
    let (mut set, mut unset) = (0, 0);
    for root in ["acme.types.All", "acme.types.Legacy"] {
        let descriptor = pool_types().get_message_by_name(root).unwrap();
        for field in descriptor.fields() {
            let def = schema.message(root).unwrap().field(field.name()).unwrap();
            // 手動建立的定義沒有 descriptor，結果也要相同
            let by_number = FieldDef::new(field.name(), field.number(), def.ty.clone());
            let empty = DynamicMessage::new(descriptor.clone());
            assert_eq!(show(&empty, def), "unset", "{root}.{}", field.name());
            assert_eq!(show(&empty, &by_number), "unset", "{root}.{}", field.name());

            for value in contents(&field) {
                let mut message = empty.clone();
                message.set_field(&field, value.clone());
                let actual = show(&message, def);
                let context = format!("{root}.{} = {value}: {actual}", field.name());
                assert!(!actual.starts_with("error"), "{context}");
                assert_eq!(actual != "unset", message.has_field(&field), "{context}");
                assert_eq!(actual, show(&message, &by_number), "{context}");
                *if actual == "unset" { &mut unset } else { &mut set } += 1;
            }
        }
    }
    assert!(set > 40 && unset > 15, "{set} set, {unset} unset");
}

/// 每個執行緒解碼的 message 各用一份 descriptor，仍然可以放在同一批。
#[test]
fn batches_decoded_by_several_threads() {
    let count = "prev.count(p, p.type == \"LOGIN_FAIL\" && p.geo.country == \"TW\")";
    let rule = serde_json::json!([{
        "id": "fails", "when": format!("{count} == 7"), "evidence": "records", "emit": { "ts": "last.ts" }
    }]);
    let env = Env::builder().schema(common::schema()).build().unwrap();
    let engine = Engine::new(env, common::rules(rule)).unwrap();
    let event = audit(
        r#"{"type": "LOGIN_FAIL", "ts": "2026-03-01T11:00:00Z", "geo": {"country": "TW"},
            "params": {"os": "mac"}, "elapsed": "1.5s"}"#,
    );
    let bytes = event.encode_to_vec();
    let decode = || engine.snapshot().decode("acme.AuditEvent", &bytes).unwrap();
    let batch: Vec<_> = thread::scope(|scope| {
        let threads: Vec<_> = (0..8).map(|_| scope.spawn(decode)).collect();
        threads.into_iter().map(|thread| thread.join().unwrap()).collect()
    });
    for message in &batch {
        assert_eq!(serde_json::to_value(message).unwrap(), serde_json::to_value(&event).unwrap());
    }
    let result = engine.eval(&batch, &common::options()).unwrap();
    assert_eq!((common::hit_ids(&result), result.errors.len()), (vec!["fails"], 0));
    assert_eq!(result.hits[0].evidence.len(), 8);
}

#[test]
fn decoded_messages_keep_custom_options() {
    let source = r#"
        syntax = "proto3";
        package t;
        import "google/protobuf/descriptor.proto";
        extend google.protobuf.MessageOptions { string owner = 50001; }
        message M { option (owner) = "security"; int32 n = 1; }
    "#;
    let dir = std::env::temp_dir().join(format!("protorule-options-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("t.proto"), source).unwrap();
    let mut compiler = protox::Compiler::new([&dir]).unwrap();
    compiler.include_imports(true).open_file("t.proto").unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    let schema = Schema::from_descriptor_pool(compiler.descriptor_pool(), &["t.M"]).unwrap();
    let env = Env::builder().schema(schema).build().unwrap();

    let message = env.compile(vec![]).unwrap().decode("t.M", b"\x08\x05").unwrap();
    let owner = message.descriptor().parent_pool().get_extension_by_name("t.owner").unwrap();
    let options = message.descriptor().options();
    assert_eq!(options.get_extension(&owner).as_str(), Some("security"));
}

/// prost-reflect 的 descriptor 遇到遞迴型別，印出時會無限遞迴，schema 不可以跟著印。
#[test]
fn recursive_types_can_be_printed() {
    let schema = schema_types();
    let child = schema.message("acme.types.All").unwrap().field("child").unwrap();
    assert_eq!(child.ty, Type::message("acme.types.All"));
    assert!(format!("{child:?}").contains(r#"name: "child", number: 51"#));
    for text in [format!("{schema:?}"), format!("{schema:#?}")] {
        for part in ["acme.types.Legacy", "any_struct", "COLOR_UNSPECIFIED", "google.protobuf.Any"]
        {
            assert!(text.contains(part), "{part}");
        }
    }
}

#[test]
fn messages_from_an_older_schema() {
    let old = compile(
        "older",
        r#"
        syntax = "proto3";
        package t;
        enum Level { NONE = 0; HIGH = 1; }
        message Child { int32 x = 1; }
        message M {
          int32 retyped = 1;
          int32 gained_presence = 2;
          optional int32 lost_presence = 3;
          Level level = 4;
          Child child = 5;
        }
        "#,
    );
    let new = compile(
        "newer",
        r#"
        syntax = "proto3";
        package t;
        enum Level { NONE = 0; HIGH = 1; }
        message Child { int32 x = 1; }
        message M {
          string retyped = 1;
          optional int32 gained_presence = 2;
          int32 lost_presence = 3;
          Level level = 4;
          Child child = 5;
          optional string added = 6;
        }
        "#,
    );
    let schema = Schema::from_descriptor_pool(new, &["t.M"]).unwrap();
    let read = |json: &str, field: &str| read_as(&schema, &message_from(&old, "t.M", json), field);
    for field in ["retyped", "gained_presence", "lost_presence", "level", "child", "added"] {
        assert_eq!(read("{}", field), "unset", "{field}");
    }
    assert_eq!(read(r#"{"level": "HIGH"}"#, "level"), "enum(1)");
    assert_eq!(read(r#"{"level": "NONE"}"#, "level"), "unset");
    assert_eq!(read(r#"{"child": {}}"#, "child"), "t.Child");

    // 型別不同時，只有真的有內容才算不符
    assert_eq!(read(r#"{"retyped": 0}"#, "retyped"), "unset");
    let mismatch = "error: retyped: expected string, found int";
    assert_eq!(read(r#"{"retyped": 5}"#, "retyped"), mismatch);

    // 有沒有 presence 以新的 schema 為準
    assert_eq!(read(r#"{"gainedPresence": 0}"#, "gained_presence"), "0");
    assert_eq!(read(r#"{"lostPresence": 0}"#, "lost_presence"), "unset");
    assert_eq!(read(r#"{"lostPresence": 3}"#, "lost_presence"), "3");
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
    let pool = compile("proto2", source);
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
