# protorule

對一批 protobuf message 執行規則比對的 Rust library。

規則是文字，可以存在檔案或資料庫，不必重新編譯程式。一條規則能同時看最後一筆、之前的紀錄與整批資料的統計；欄位、型別、函數在載入時就檢查完，不會等到有資料才發現寫錯。

- **跨多筆資料**：`prev.count(...)`、`records.avg(...)`、分組、時間範圍
- **載入時檢查**：錯誤附上位置與修正建議，有任何一條寫錯就整份不生效
- **熱更新**：執行中替換規則或 schema，不中斷比對
- **可擴充**：用 trait 加入自己的函數與聚合
- **可追查**：`explain` 列出每個運算式的值，說明為什麼命中或沒命中

## 一條規則

同一個使用者在一小時內登入失敗三次以上，接著匯出資料：

```yaml
- id: export-after-fails
  description: 一小時內登入失敗三次以上，接著匯出資料
  tags: [security]
  message: acme.AuditEvent
  group_by: msg.user_id
  let:
    recent_fails: prev.filter(p, p.type == "LOGIN_FAIL" && p.ts >= now() - 1h)
  when: last.type == "EXPORT" && recent_fails.count() >= 3
  emit:
    fails: recent_fails.count()
    megabytes: round(last.bytes_out / 1000000, 1)
  evidence: recent_fails
```

`last` 是最後一筆，`prev` 是同組裡更早的資料。`when` 成立時就算命中，輸出 `emit` 的值，以及 `evidence` 是哪幾筆。完整語法見 [docs/LANGUAGE.md](docs/LANGUAGE.md)。

## 五分鐘上手

加入相依套件。`prost-reflect` 與 `jiff` 的型別會出現在 API 裡，版本要和 protorule 相同：

```toml
[dependencies]
protorule = { path = "../protorule" }
prost-reflect = { version = "0.16", features = ["serde"] }
protox = "0.10"
serde_json = "1"
serde_yaml_ng = "0.10"
```

最後三個只有這個範例需要：`protox` 用來編譯 `.proto`，另外兩個用來讀 JSON 與 YAML。規則的型別 `Rule` 支援 serde，用哪種格式都可以。

```rust
use prost_reflect::{DescriptorPool, DynamicMessage};
use protorule::{Engine, Env, EvalOptions, OwnedValue, Rule, Schema};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // proto 定義。正式環境通常用 DescriptorPool::decode 讀取 protoc 或 buf 產生的檔案
    let files = protox::compile(["acme.proto"], ["tests/fixtures"])?;
    let pool = DescriptorPool::from_file_descriptor_set(files)?;
    let schema = Schema::from_descriptor_pool(pool.clone(), &["acme.AuditEvent"])?;

    // 編譯規則。有錯就在這裡一次列出來
    let rules: Vec<Rule> = serde_yaml_ng::from_str(&std::fs::read_to_string("examples/rules.yaml")?)?;
    let env = Env::builder().schema(schema).build()?;
    let engine = Engine::new(env, rules)?;

    // 一批資料，依先後排列。實際使用時多半是 engine.snapshot().decode(型別, bytes)
    let descriptor = pool.get_message_by_name("acme.AuditEvent").unwrap();
    let mut batch = Vec::new();
    for json in [
        r#"{"userId": "amy", "type": "LOGIN_FAIL", "ts": "2026-03-01T11:20:00Z"}"#,
        r#"{"userId": "bob", "type": "LOGIN_OK", "ts": "2026-03-01T11:25:00Z"}"#,
        r#"{"userId": "amy", "type": "LOGIN_FAIL", "ts": "2026-03-01T11:30:00Z"}"#,
        r#"{"userId": "amy", "type": "LOGIN_FAIL", "ts": "2026-03-01T11:40:00Z"}"#,
        r#"{"userId": "amy", "type": "EXPORT", "ts": "2026-03-01T11:50:00Z", "bytesOut": "52400000"}"#,
    ] {
        let mut json = serde_json::Deserializer::from_str(json);
        batch.push(DynamicMessage::deserialize(descriptor.clone(), &mut json)?);
    }

    // 指定 now() 的值，讓結果固定；平常用 EvalOptions::new() 就是目前時間
    let options = EvalOptions::new().now("2026-03-01T12:00:00Z".parse()?);
    let result = engine.eval(&batch, &options)?;

    assert_eq!(result.hits.len(), 1);
    assert_eq!(result.hits[0].emit["fails"], OwnedValue::Int(3));
    assert_eq!(result.hits[0].evidence, [0, 2, 3]);
    println!("{}", serde_json::to_string_pretty(&result)?);
    Ok(())
}
```

`result.hits` 是命中的規則，`result.errors` 是求值失敗的規則。一條規則失敗（例如除以 0）不影響其他規則。

更多範例：

| 範例 | 內容 |
|---|---|
| [`quickstart`](examples/quickstart.rs) | 從 bytes 解碼、求值，並用 `explain` 說明沒命中的原因 |
| [`custom_function`](examples/custom_function.rs) | 自訂函數與聚合，並在編譯規則時檢查常數參數 |
| [`hot_reload`](examples/hot_reload.rs) | 一邊求值，一邊替換規則 |

```bash
cargo run --example quickstart
```

## 使用前要知道的事

- **順序就是先後**。引擎不會依時間排序，最後一個元素就是 `last`。
- **引擎沒有記憶**。每次只看傳入的這一批，要看多久以前的資料，就由呼叫的程式湊齊。
- **只檢查 `last` 所在的那一組**。寫了 `group_by` 時，一條規則每次最多命中一次。
- **沒有值時讀到預設值**，不是 null。`last.score < 10` 對沒有 `score` 的資料也成立，見[語言手冊](docs/LANGUAGE.md#5-沒有值的時候)。
- **第一版沒有外傳變數**。`company_id` 這類條件請從 message 的欄位取得。
- 時區資料預設來自作業系統。容器裡沒有時（例如 distroless），請開啟 `jiff` 的 `tzdb-bundle-always`。
- 需要 Rust 1.101 以上。

不使用 `prost-reflect` 時，設定 `default-features = false`，再為自己的資料型別實作 `Record`。

## 文件

| 文件 | 對象 |
|---|---|
| [docs/LANGUAGE.md](docs/LANGUAGE.md) | 寫規則的人 |
| [docs/MIGRATION.md](docs/MIGRATION.md) | 從 filter-dsl 轉過來的人 |
| [docs/BENCHMARK.md](docs/BENCHMARK.md) | 效能數字與量測方法 |
| [docs/DESIGN.md](docs/DESIGN.md) | 想了解或修改內部設計的人 |
| `cargo doc --open` | API 說明 |

## 授權

[MIT](LICENSE)
