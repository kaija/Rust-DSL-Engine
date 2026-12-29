//! 一邊求值，一邊替換規則。
//!
//! 執行：`cargo run --example hot_reload`

use std::{
    collections::BTreeMap,
    error::Error,
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::Duration,
};

use prost_reflect::{DescriptorPool, DynamicMessage};
use protorule::{Engine, Env, EvalOptions, Rule, Schema};

const FIRST: &str = r#"
- id: big-order
  message: acme.Order
  when: last.amount > 1000
"#;

const SECOND: &str = r#"
- id: big-order
  message: acme.Order
  when: last.amount > 500
- id: any-company
  when: last.company_id == "c-1"
"#;

/// `amout` 打錯字。
const BROKEN: &str = r#"
- id: big-order
  message: acme.Order
  when: last.amout > 500
"#;

fn main() -> Result<(), Box<dyn Error>> {
    let files = protox::compile(["acme.proto"], ["tests/fixtures"])?;
    let pool = DescriptorPool::from_file_descriptor_set(files)?;
    let schema = Schema::from_descriptor_pool(pool.clone(), &["acme.Order", "acme.Ping"])?;
    let env = Env::builder().schema(schema).build()?;
    let engine = Engine::new(env, parse(FIRST)?)?;

    let descriptor = pool.get_message_by_name("acme.Order").ok_or("missing message type")?;
    let json = serde_json::json!({ "companyId": "c-1", "amount": 800 });
    let batch = [DynamicMessage::deserialize(descriptor, json)?];

    let stop = AtomicBool::new(false);
    thread::scope(|scope| {
        // 求值不會等待 reload；每次求值從頭到尾使用同一個版本
        let worker = scope.spawn(|| {
            let mut hits_by_version = BTreeMap::new();
            while !stop.load(Ordering::Relaxed) {
                if let Ok(result) = engine.eval(&batch, &EvalOptions::new()) {
                    hits_by_version.insert(result.version, result.hits.len());
                }
            }
            hits_by_version
        });

        let outcome = reload_twice(&engine);
        stop.store(true, Ordering::Relaxed);
        if let Ok(hits) = worker.join() {
            println!("各版本的命中數：{hits:?}");
        }
        outcome
    })
}

/// 何時 reload 由呼叫端決定，例如檔案變更、管理介面或定時檢查。
fn reload_twice(engine: &Engine) -> Result<(), Box<dyn Error>> {
    thread::sleep(Duration::from_millis(50));

    // 成功時回報每條規則套用到哪些型別，以及該型別缺少、會讀成預設值的欄位
    let report = engine.reload(parse(SECOND)?)?;
    println!("已啟用版本 {}", report.version);
    for rule in &report.rules {
        println!("  {}：{:?}", rule.rule_id, rule.applies_to);
    }
    thread::sleep(Duration::from_millis(50));

    // 任何一條規則有錯就整份拒絕，繼續使用目前的版本
    if let Err(errors) = engine.reload(parse(BROKEN)?) {
        println!("\n新規則有錯，維持版本 {}：\n{errors}", engine.snapshot().version());
    }
    Ok(())
}

fn parse(yaml: &str) -> Result<Vec<Rule>, serde_yaml_ng::Error> {
    serde_yaml_ng::from_str(yaml)
}
