//! 從 protobuf 資料到規則結果的完整流程。
//!
//! 執行：`cargo run --example quickstart`

use std::error::Error;

use prost_reflect::{DescriptorPool, DynamicMessage, prost::Message};
use protorule::{Engine, Env, EvalOptions, Rule, Schema};

const RULES: &str = include_str!("rules.yaml");

/// 依先後排列，最後一筆是觸發這次比對的事件。
const EVENTS: [&str; 5] = [
    r#"{"userId": "amy", "type": "LOGIN_FAIL", "ts": "2026-03-01T11:20:00Z"}"#,
    r#"{"userId": "bob", "type": "LOGIN_OK",   "ts": "2026-03-01T11:25:00Z"}"#,
    r#"{"userId": "amy", "type": "LOGIN_FAIL", "ts": "2026-03-01T11:30:00Z"}"#,
    r#"{"userId": "amy", "type": "LOGIN_FAIL", "ts": "2026-03-01T11:40:00Z"}"#,
    r#"{"userId": "amy", "type": "EXPORT", "ts": "2026-03-01T11:50:00Z", "bytesOut": "52400000"}"#,
];

fn main() -> Result<(), Box<dyn Error>> {
    // 1. 載入 proto 定義，並登記哪些型別可以當作輸入。正式環境通常是用
    //    `DescriptorPool::decode` 讀取 protoc 或 buf 產生的 FileDescriptorSet
    let files = protox::compile(["acme.proto"], ["tests/fixtures"])?;
    let pool = DescriptorPool::from_file_descriptor_set(files)?;
    let schema = Schema::from_descriptor_pool(pool.clone(), &["acme.AuditEvent"])?;

    // 2. 編譯規則。語法、欄位或型別有錯，在這裡就會一次列出來
    let env = Env::builder().schema(schema).build()?;
    let rules: Vec<Rule> = serde_yaml_ng::from_str(RULES)?;
    let engine = Engine::new(env, rules)?;

    // 3. 用同一份規則集解碼並求值。`now` 平常不用指定，這裡固定下來讓結果每次都一樣
    let payloads = sample_payloads(&pool)?;
    let rules = engine.snapshot();
    let batch = payloads
        .iter()
        .map(|bytes| rules.decode("acme.AuditEvent", bytes))
        .collect::<Result<Vec<_>, _>>()?;
    let options = EvalOptions::new().now("2026-03-01T12:00:00Z".parse()?).tz_name("Asia/Taipei")?;
    let result = rules.eval(&batch, &options)?;
    println!("{}\n", serde_json::to_string_pretty(&result)?);

    // 4. 結果和預期不同時，用 explain 看每個運算式算出什麼。少了第一筆就只失敗兩次
    println!("{}", rules.explain("export-after-fails", &batch[1..], &options)?);
    Ok(())
}

/// 正式環境的 bytes 來自訊息佇列或資料庫，這裡由 JSON 產生。
fn sample_payloads(pool: &DescriptorPool) -> Result<Vec<Vec<u8>>, Box<dyn Error>> {
    let descriptor = pool.get_message_by_name("acme.AuditEvent").ok_or("missing message type")?;
    let mut payloads = Vec::new();
    for json in EVENTS {
        let mut json = serde_json::Deserializer::from_str(json);
        let message = DynamicMessage::deserialize(descriptor.clone(), &mut json)?;
        payloads.push(message.encode_to_vec());
    }
    Ok(payloads)
}
