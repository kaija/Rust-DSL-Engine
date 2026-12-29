//! 整合測試共用：編譯 fixture proto，並由 JSON 建立 message。
#![allow(dead_code, clippy::unwrap_used)]

use std::sync::OnceLock;

use prost_reflect::{DescriptorPool, DynamicMessage};
use protorule::{EvalOptions, EvalResult, Rule, Schema};

pub const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");

fn compile(files: &[&str]) -> DescriptorPool {
    let files = protox::compile(files, [FIXTURES]).unwrap();
    DescriptorPool::from_file_descriptor_set(files).unwrap()
}

pub fn pool() -> DescriptorPool {
    static POOL: OnceLock<DescriptorPool> = OnceLock::new();
    POOL.get_or_init(|| compile(&["acme.proto"])).clone()
}

/// 更新後的 schema，見 `acme_v2.proto`。
pub fn pool_v2() -> DescriptorPool {
    static POOL: OnceLock<DescriptorPool> = OnceLock::new();
    POOL.get_or_init(|| compile(&["acme_v2.proto"])).clone()
}

/// 每一種欄位型別，見 `types.proto` 與 `legacy.proto`。
pub fn pool_types() -> DescriptorPool {
    static POOL: OnceLock<DescriptorPool> = OnceLock::new();
    POOL.get_or_init(|| compile(&["types.proto", "legacy.proto"])).clone()
}

pub fn schema() -> Schema {
    let roots = ["acme.AuditEvent", "acme.Order", "acme.Ping"];
    Schema::from_descriptor_pool(pool(), &roots).unwrap()
}

pub fn schema_v2() -> Schema {
    Schema::from_descriptor_pool(pool_v2(), &["acme.AuditEvent"]).unwrap()
}

pub fn schema_types() -> Schema {
    Schema::from_descriptor_pool(pool_types(), &["acme.types.All", "acme.types.Legacy"]).unwrap()
}

/// 由 JSON 陣列建立規則。
pub fn rules(json: serde_json::Value) -> Vec<Rule> {
    serde_json::from_value(json).unwrap()
}

/// 固定在 2026-03-01T12:00:00Z、時區 UTC。
pub fn options() -> EvalOptions {
    EvalOptions::new().now("2026-03-01T12:00:00Z".parse().unwrap())
}

pub fn hit_ids(result: &EvalResult) -> Vec<&str> {
    result.hits.iter().map(|hit| &*hit.rule_id).collect()
}

pub fn message(type_name: &str, json: &str) -> DynamicMessage {
    message_from(&pool(), type_name, json)
}

pub fn message_from(pool: &DescriptorPool, type_name: &str, json: &str) -> DynamicMessage {
    let descriptor = pool.get_message_by_name(type_name).unwrap();
    let mut deserializer = serde_json::Deserializer::from_str(json);
    let message = DynamicMessage::deserialize(descriptor, &mut deserializer).unwrap();
    deserializer.end().unwrap();
    message
}

pub fn audit(json: &str) -> DynamicMessage {
    message("acme.AuditEvent", json)
}

pub fn order(json: &str) -> DynamicMessage {
    message("acme.Order", json)
}

pub fn ping(json: &str) -> DynamicMessage {
    message("acme.Ping", json)
}
