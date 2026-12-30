# protorule 設計文件

| | |
|---|---|
| 狀態 | 第一版（v0.1）已實作，內容與程式一致 |
| 日期 | 2026-12-29 |
| 對應任務 | [TASKS.md](TASKS.md) |

protorule 是一個 Rust library crate。它把文字規則編譯成經過型別檢查的運算式，對一批同型別的 protobuf message 求值，回報哪些規則命中、算出什麼值、由哪幾筆 record 造成。

---

## 1. 範圍

### 1.1 目標

1. 對一批同型別 protobuf message 做規則比對，規則可以看最後一筆、之前的紀錄，或整批。
2. 規則是文字 DSL，載入時就完成語法與型別檢查，錯誤附位置與修正建議。
3. 使用者可以用 trait 擴充純量函數與聚合函數。
4. 規則與 schema 可以在執行中替換（hot reload），不中斷求值。
5. 數百條規則一起跑時，單一規則的執行期錯誤不影響其他規則。

### 1.2 第一版不做

| 不做 | 原因 |
|---|---|
| 外傳變數（`$company_id`） | 延後，語法先保留，見 §18.1 |
| 跨 message type 關聯（join） | 輸入已定為一批同型別 message |
| 引擎內部的 window 或狀態 | 由呼叫端湊齊一批 |
| 規則索引、共用子運算式 | 先求正確；量測結果與建議順序見 §18.2 |
| 檔案監看、資料庫來源 | 只提供 reload API，由呼叫端觸發 |
| map 的走訪、list 排序、list/map/message 的相等比較 | 需求未出現 |
| CLI | 之後可另加 |

### 1.3 名詞

| 名詞 | 意義 |
|---|---|
| batch | 一次求值的輸入，同一 message type，順序即先後 |
| last | batch 的最後一筆，也就是觸發事件 |
| group | batch 中與 last 的 `group_by` key 相同的 record；沒寫 `group_by` 就是整批 |
| root type | 登記為可當 batch 型別的 message type |
| snapshot | 一份不可變、已編譯的 `RuleSet` |

---

## 2. 決策紀錄

| # | 決策 | 備註 |
|---|---|---|
| D1 | 輸入是一批同型別 message，引擎無狀態 | 取代早期的「跨型別關聯」選項 |
| D2 | 以傳入順序為準，最後一個元素就是 `last` | 亂序由上游處理 |
| D3 | `group_by` 只求值 last 所屬的那一組 | 每條規則每次最多一個 Hit |
| D4 | 中綴運算子＋lambda 語法，編譯期型別檢查 | 不相容 filter-dsl，對照表見附錄 A |
| D5 | 規則是結構化資料：`when`、`emit`、`evidence` 各為運算式 | 可存 YAML、JSON、資料庫 |
| D6 | 缺值一律讀成型別預設值，用 `has()` 區分 | 語言裡沒有 null |
| D7 | i64、u64、f64 三種數值，混合運算提升為 f64 | |
| D8 | `now()` 在一次求值內固定、可注入；時區預設 UTC、可逐次指定 | |
| D9 | 執行期錯誤逐條隔離並回報 | |
| D10 | 規則可套用多種型別；沒寫 `message` 就套用全部 root type | 缺欄位讀預設值，見 §10 |
| D11 | 擴充只用 trait：`Function` 與 `Aggregate` | |
| D12 | 以 `Record` trait 抽象資料來源，第一版附 prost-reflect | |
| D13 | reload 是整份替換；任一條編譯失敗就整份拒絕 | schema 可一起換 |
| D14 | 規則作者可信，但有資源上限 | |
| D15 | 第一版直接走訪型別化的運算式樹 | 效能不設指標，附 benchmark |
| D16 | 單一 crate＋feature，名稱 `protorule` | |

以下是寫文件與實作時補上的決定：

| # | 決策 | 理由 |
|---|---|---|
| D17 | `emit` 項目之間可以互相引用，**不看書寫順序**，循環引用是編譯錯誤 | JSON 物件與 Postgres `jsonb` 不保證保留順序 |
| D18 | `group_by` 可以寫多個運算式 | 第一版沒有外傳變數，常需要 `company_id`＋`user_id` 一起分組 |
| D19 | `uint - uint` 的結果是 int | 兩個計數相減常是負數，若維持 uint 會變成溢位錯誤 |
| D20 | `bucket(value, 邊界, 標籤)` 取代 `[[0, 100, "low"], …]` | 混合型別的 list 無法做型別檢查；邊界寫法也不會留下空隙 |
| D21 | enum 可直接跟字串常數比較，名稱在編譯期檢查 | `last.type == "exprot"` 會在載入時被抓到 |
| D22 | `Function` 多一個有預設實作的 `specialize` | 讓 regex 這類函數在編譯規則時就處理常數參數 |
| D23 | 規則多一個 `let` 段，定義可用在 `when`、`emit`、`evidence`；用到時才求值，每次求值最多算一次 | T17 試寫時，同一個條件要重複寫三次，而且已經寫得不一致 |
| D24 | 集合方法 `tail(n)` 取最後 n 個 | 「連續 N 筆」原本只能用 `prev[prev.count() - 2]` 這種索引 |
| D25 | `FunctionError` 有 `Argument { index, message }` 與 `StringLimit`，`CallCx` 帶 `max_string_len` | 編譯錯誤能標在有問題的參數上；`replace`、`concat` 能在配置記憶體之前就擋下過長的結果 |
| D26 | 結果的 JSON 一律 snake_case；`&R` 也是 `Record` | 欄位與列舉值寫法一致，下游好處理；batch 可以放引用，不必複製 message |
| D27 | explain 區分「錯誤在這裡」與「內層出錯」，標出讀成預設值的缺欄位，決定 `any`／`all` 結果的元素一定列出 | 這些是查規則為什麼命中或沒命中時最需要的資訊 |
| D28 | 只由 crate 產生的公開 struct 都是 `#[non_exhaustive]`；`CallCx` 另外提供 `CallCx::new` | 之後加欄位不算破壞相容；自訂函數仍然可以單獨測試。`Rule` 由使用者建立，所以維持可以直接寫 |
| D29 | 使用者文件的規則與運算式都由 `tests/docs.rs` 執行 | 文件的範例最容易過時，也最常被照抄 |
| D30 | 集合方法 `busiest(x, 時間, 時長)` 傳回最密集的那一段，而不是只傳回次數 | 原本要拿每一筆和其他每一筆比較，數百筆就超過步數上限；傳回 list 才能接著計算不重複的值，或當成 `evidence` |

---

## 3. 架構

### 3.1 流程

```text
 Rule（serde 結構）          DescriptorPool
      │                           │
      ▼                           ▼
  syntax: 字串 → AST          record: → Schema
      │                           │
      └──────────┬────────────────┘
                 ▼
     check: AST ＋ Schema ＋ 函數表 → 型別化 IR
                 │        （每條規則 × 每個適用型別）
                 ▼
        RuleSet（不可變快照）──► Engine（原子切換）
                                    │
   batch: &[impl Record] ──────────►│
                                    ▼
                  eval: group → when → emit → evidence（let 用到時才算）
                                    │
                                    ▼
                      EvalResult { hits, errors }
```

### 3.2 模組

```text
src/
  lib.rs            公開匯出
  schema.rs         Type、FieldDef、MessageDef、EnumDef、Schema
  value.rs          Value、OwnedValue、MessageRef、ListRef、MapRef
  rule.rs           Rule 與 serde
  error.rs          CompileError、RuleError、EvalError
  env.rs            Env、EnvBuilder、Limits
  engine.rs         Engine、RuleSet、ReloadReport
  syntax/           span、lexer、ast、parser
  check/            ir、expr、collection、rule、infer
  eval/             ops、collection、rule、explain
  functions/        Function、Aggregate、registry、builtin、string、time、stats、math
  record/           Record、ListAccess、MapAccess、prost
tests/              整合測試與 proto fixtures
benches/  examples/
```

相依方向：`syntax` 只依賴 `error`；`check` 依賴 `syntax`、`schema`、`functions`；`eval` 只認 IR，不認 AST（只共用運算子與位置的型別）；只有 `record/prost.rs` 與 `record/prost/` 使用 `prost_reflect`，例外是 `FieldDef` 與 `Schema` 會保存讀取和解碼用的 descriptor。

### 3.3 相依套件

實際使用的版本以 `Cargo.lock` 為準。

| 套件 | 版本 | 用途 |
|---|---|---|
| `prost-reflect` | 0.16 | protobuf 後端，選用（feature `prost-reflect`，預設開啟） |
| `prost` | 0.14 | 同上 |
| `jiff` | 1 | 時間與時區 |
| `regex` | 1 | 線性時間 regex |
| `arc-swap` | 1 | 快照原子切換 |
| `serde` | 1 | `Rule` 與結果的序列化；需開 `derive` 與 `rc`（結果型別含 `Arc<str>`） |
| `thiserror` | 2 | 錯誤型別 |
| `protox`、`serde_json`、`serde_yaml_ng`、`proptest`、`criterion` | 0.10、1、0.10、1、0.8 | 只在開發時使用 |

- edition 2024，MSRV 1.101。開發與 CI 都用 `rust-toolchain.toml` 指定的 1.101.0，所以共同檢查同時也是 MSRV 檢查。
- lexer 與 parser 手寫，不用 parser 套件。文法很小，手寫較容易給出好的錯誤位置。
- 不綁 YAML 套件，呼叫端自行選擇（`serde_yaml` 已停止維護）。範例與文件測試使用 `serde_yaml_ng`。
- 執行環境若沒有系統時區資料（例如 distroless 容器），呼叫端要開啟 jiff 的 `tzdb-bundle-always`。

---

## 4. 規則格式

```yaml
id: export-after-fails           # 必填，同一份規則集內唯一
description: 多次登入失敗後匯出資料   # 選填
tags: [security, ato]            # 選填，原樣帶到結果
message: [acme.AuditEvent]       # 選填，一個或多個；省略＝所有 root type
group_by: [msg.company_id, msg.user_id]   # 選填，一個或多個
let:                             # 選填，共用定義
  recent_fails: prev.filter(p, p.type == "LOGIN_FAIL" && p.ts >= now() - 1h)
when: last.type == "EXPORT" && recent_fails.count() > 3   # 必填，型別必須是 bool
emit:                            # 選填
  fails: recent_fails.count()
  level: bucket(fails, [5, 10], ["low", "mid", "high"])
evidence: recent_fails           # 選填，預設 last
```

<!-- api -->
```rust
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    pub id: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub message: OneOrMany,
    #[serde(default)]
    pub group_by: OneOrMany,
    #[serde(default, rename = "let")]
    pub definitions: BTreeMap<String, String>,
    pub when: String,
    #[serde(default)]
    pub emit: BTreeMap<String, String>,
    #[serde(default)]
    pub evidence: Option<String>,
}

/// 接受單一字串或字串陣列；空陣列代表沒寫。
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(from = "OneOrManyRepr", into = "Vec<String>")]
pub struct OneOrMany(pub Vec<String>);
```

各段可以使用的名稱與型別限制：

| 段落 | 可用名稱 | 結果型別 |
|---|---|---|
| `group_by` | `msg`（當前這筆） | bool、int、uint、string、bytes、enum、timestamp、duration |
| `let` | `last`、`prev`、`records`、其他 `let` 名稱 | 任何型別，包含 record 與 record list |
| `when` | 同上 | bool |
| `emit` | 同上，加上其他 emit 名稱 | 純量或純量 list；enum 會輸出成名稱字串 |
| `evidence` | 與 `when` 相同 | 單筆 record 或 record list |

`prev` 不含 last；`records` 等於 `prev` 加上 `last`。三者都只包含該 group。

`let` 的規則：

- 不看書寫順序，循環引用是 E010。沒用到的定義也會做型別檢查。
- 用到時才求值，算過一次就重複使用，所以 `last.type == "EXPORT" && recent_fails.count() > 3` 的短路仍然有效。
- 內容是常數時，等同直接寫在使用的地方：可以當 `bucket` 的邊界，也可以放 enum 名稱清單，例如 `kinds: '["LOGIN_OK", "EXPORT"]'` 配 `last.type in kinds`。每個定義都是運算式字串，所以在 YAML、JSON 裡，單獨的數字與 list 要加引號：`limit: "100"`（有些 YAML 套件會自動把數字轉成字串，但不要依賴它）。
- `emit` 可以寫 `fails: fails` 直接輸出同名的定義。同名但值不同是 E009，避免一個名稱有兩種意思。
- `let` 只是規則的一段；運算式裡沒有 `let` 語法。

---

## 5. 語法

### 5.1 詞彙

| 類別 | 規則 |
|---|---|
| 空白與註解 | 空白忽略；`//` 到行尾是註解 |
| 識別字 | `[A-Za-z_][A-Za-z0-9_]*`；`.` 後面可以是任何識別字，包含保留字 |
| 整數 | `42`、`1_000`；超過 i64 上限但在 u64 內者型別為 uint |
| 浮點 | `1.5`、`1e3`、`2.5e-1` |
| 字串 | `"…"` 或 `'…'`，跳脫：`\\ \" \' \n \r \t \u{1F600}` |
| 原始字串 | `r"\d+\.\d+"`，不處理跳脫，適合 regex |
| 時長 | `500ms`、`30s`、`5m`、`1h30m`、`30d`、`2w`；單位由大到小、各出現一次；`d` 固定是 24 小時 |
| 保留字 | `true` `false` `in` `last` `prev` `records` `msg` |
| 保留但未支援 | `$name`、`??`、`null`、`let`、`if`，回報 E015 並說明替代寫法 |

欄位一律用 proto 裡的原名（`user_id`），不接受 JSON 名稱（`userId`）。

### 5.2 文法

```ebnf
expr     = or [ "?" expr ":" expr ] ;
or       = and { "||" and } ;
and      = cmp { "&&" cmp } ;
cmp      = add [ cmp_op add ] ;                 (* 不可連寫：a < b < c 是語法錯誤 *)
cmp_op   = "==" | "!=" | "<" | "<=" | ">" | ">=" | "in" ;
add      = mul { ( "+" | "-" ) mul } ;
mul      = unary { ( "*" | "/" | "%" ) unary } ;
unary    = { "!" | "-" } postfix ;
postfix  = primary { "." IDENT [ "(" [ args ] ")" ] | "[" expr "]" } ;
primary  = literal | IDENT [ "(" [ args ] ")" ] | list | "(" expr ")" ;
list     = "[" [ args ] "]" ;
args     = expr { "," expr } [ "," ] ;
```

`-9223372036854775808` 要特別處理：負號後面的 `9223372036854775808` 允許合併成 i64 最小值。

### 5.3 函數與方法呼叫

- 純量函數有兩種等價寫法：`lower(last.user_id)` 與 `last.user_id.lower()`。
- 集合運算只有方法寫法：`prev.count(p, p.ok)`。
- lambda 不是獨立語法。parser 只產生一般的參數列，由型別檢查器依**參數個數**判斷：某聚合需要 `k` 個額外參數時，`k` 個是直接形式，`k + 2` 個是 lambda 形式（前兩個是參數名與主體）。

```text
xs.sum()                    直接形式，xs 是數值 list
prev.sum(p, p.amount)       lambda 形式
xs.top(3)                   直接形式，k = 1
prev.top(p, p.os, 3)        lambda 形式，k = 1
```

- lambda 參數名不可以是保留字，也不可以遮蔽外層名稱（E009）。內層 lambda 看得到外層參數。

---

## 6. 型別系統

### 6.1 型別

<!-- api -->
```rust
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Type {
    Bool,
    Int,
    UInt,
    Float,
    String,
    Bytes,
    Timestamp,
    Duration,
    Enum(Arc<str>),
    Message(Arc<str>),
    List(Arc<Type>),
    Map(Arc<Type>, Arc<Type>),
}
```

檢查器內部另有 `Record(name)`：欄位存取與 `Message` 相同，但帶有 batch 索引，只有它能當 `evidence`。它不出現在公開 API。

### 6.2 protobuf 對應

| protobuf | Type |
|---|---|
| `bool` | Bool |
| `int32` `int64` `sint32` `sint64` `sfixed32` `sfixed64` | Int |
| `uint32` `uint64` `fixed32` `fixed64` | UInt |
| `float` `double` | Float |
| `string`、`bytes` | String、Bytes |
| enum | Enum |
| `google.protobuf.Timestamp`、`Duration` | Timestamp、Duration |
| `google.protobuf.*Value` 包裝型別 | 內層純量，且有 presence |
| 其他 message（含 `Struct`、`Any`） | Message |
| `repeated T`、`map<K, V>` | List、Map |
| `oneof` 成員 | 各自的型別，且有 presence |

不支援 proto2 extension。

### 6.3 預設值與 `has()`

讀到沒有值的地方，一律得到型別預設值：

| 型別 | 預設值 |
|---|---|
| Bool、Int、UInt、Float | `false`、`0`、`0`、`0.0` |
| String、Bytes、List、Map | 空 |
| Timestamp、Duration | `1970-01-01T00:00:00Z`、`0s` |
| Enum | 該 enum 的預設成員 |
| Message、Record | 空 message，每個欄位再讀到預設值 |

proto2 有自訂預設值的欄位，用它自訂的值。

「沒有值」包含：欄位未設定、父 message 未設定、map 沒有該 key、list 索引超出範圍、空 list 的 `first()`、`last()`、`min()`、`max()`、`avg()`，以及 §10 的缺欄位。

`has(x)` 的參數必須是欄位或索引存取：

| 寫法 | 為 true 的條件 |
|---|---|
| `has(m.field)`，欄位有 presence | 有被設定，即使設成預設值 |
| `has(m.field)`，欄位沒有 presence | 值不等於預設值（proto3 純量無法分辨未設定） |
| `has(m.list)`、`has(m.map)` | 不是空的 |
| `has(xs[i])`、`has(m["k"])` | 索引在範圍內、key 存在 |
| 父 message 未設定，或缺欄位 | 一律 false |

> 預設值語意有兩個容易誤用的地方，使用者文件（[LANGUAGE.md](LANGUAGE.md) §5）有詳細說明：
> `last.score < 10` 在 score 未設定時會命中；`group_by: msg.user_id` 會把所有沒有 user_id 的 record 分成同一組。需要時加上 `has(...)`。

### 6.4 常數與自動轉型

- 整數常數預設是 Int；對面是 UInt 且常數不為負時視為 UInt，對面是 Float 時視為 Float。
- Int 與 UInt 可以自動轉成 Float，只發生在需要 Float 的位置（函數參數、混合運算、list 元素）。其他型別之間不自動轉換。
- list 常數的元素型別必須一致，套用上述數值規則後決定；空 list 常數要能從使用位置得知元素型別，否則 E005。
- Enum 只能與字串常數比較或放在 `in [...]` 裡。名稱不存在就是 E005，並建議相近名稱。要比數字用 `int(e)`，要當字串處理用 `string(e)`。

---

## 7. 運算語意

由左至右求值。`&&`、`||`、`?:` 會短路；沒被求值的部分不會產生錯誤。被求值的部分出錯，整個運算式就出錯。

### 7.1 算術

| 運算 | 規則 |
|---|---|
| `+` `*`：int 與 int、uint 與 uint | 型別不變，溢位是錯誤 |
| `-`：int 與 int | int，溢位是錯誤 |
| `-`：uint 與 uint | **int**，超出 i64 範圍是錯誤 |
| `+` `-` `*`：int 與 uint 混合，或任一邊是 float | 轉成 float |
| `/` | 一律 float；除數為 0 是錯誤 |
| `%` | 只接受同型別整數；除數為 0 是錯誤；正負號同被除數 |
| 一元 `-` | int、uint（結果是 int）、float、duration |
| string `+` string | 串接 |
| timestamp `±` duration、timestamp `-` timestamp、duration `±` duration | timestamp、duration、duration |

輸入都是有限值、結果卻是 NaN 或無限大時，視為 NonFinite 錯誤。資料本身帶的 NaN、無限大照常傳遞。

### 7.2 比較

- `==`、`!=`：bool、數值、string、bytes、enum、timestamp、duration。
- `<` `<=` `>` `>=`：數值、string（位元組順序）、timestamp、duration。
- 數值混合比較採**數學上精確**的結果，不經過 float 捨入。例如 `9007199254740993 > 9007199254740992.0` 為 true。
- NaN 的比較結果一律為 false，`!=` 為 true。
- `x in list`、`key in map`。子字串用 `contains`。

### 7.3 時間

- `now()` 在一次 `eval` 內是同一個值，所有規則共用。
- 時區來自 `EvalOptions`，預設 UTC；需要時區的函數可以多傳一個時區名稱覆寫。
- `date(ts)` 回傳 Timestamp，是該時區當天的起點，所以 `date(a) == date(b)` 與 `p.ts >= date(now())` 都能直接用。
- 時長是固定長度。跨日光節約時間時，`date(now()) - 7d` 會偏一小時；以日曆計算要用 `date_add(date(now()), -7, "day")`。

---

## 8. 集合運算

`T` 是元素型別，`K` 是 lambda 結果型別。套用在 `prev`、`records`、repeated 欄位與 list 結果上。

| 方法 | 直接形式 | lambda 形式 | 結果 | 空集合 |
|---|---|---|---|---|
| `count` | `xs.count()` | `xs.count(x, 條件)` | int | 0 |
| `any` | | `xs.any(x, 條件)` | bool | false |
| `all` | | `xs.all(x, 條件)` | bool | **true** |
| `filter` | | `xs.filter(x, 條件)` | list&lt;T&gt; | 空 |
| `map` | | `xs.map(x, 運算式)` | list&lt;K&gt; | 空 |
| `first`、`last` | `xs.first()` | | T | 預設值 |
| `sum` | `xs.sum()` | `xs.sum(x, 值)` | 同輸入：int、uint、float、duration | 0 |
| `avg` | `xs.avg()` | `xs.avg(x, 值)` | float；duration 則為 duration | 0 |
| `min`、`max` | `xs.min()` | `xs.min(x, 值)` | 同輸入：數值、string、timestamp、duration | 預設值 |
| `unique` | `xs.unique()` | `xs.unique(x, 值)` | list&lt;K&gt;，依首次出現順序 | 空 |
| `tail` | `xs.tail(n)` | | list&lt;T&gt;，最後 n 個，維持原順序；不足 n 個時全部 | 空 |
| `top` | `xs.top(n)` | `xs.top(x, 值, n)` | list&lt;K&gt;，依次數遞減，同次數依首次出現 | 空 |
| `busiest` | `xs.busiest(時長)` | `xs.busiest(x, 時間, 時長)` | list&lt;T&gt;，任一段這麼長的時間內元素最多的那些，維持原順序 | 空 |

- `xs[i]`：索引從 0 開始；負的常數索引是編譯錯誤，執行期超出範圍讀預設值。
- `any`、`all` 會提早結束。
- 整數 `sum` 用 i128 累加，最後才檢查範圍，結果不受順序影響。
- `min`、`max` 略過 NaN，全部都是 NaN 時視為空集合。`top` 與 `tail` 的個數是負數常數時為 E008，執行期算出負數時視為 0。`unique`、`top` 把 `-0.0` 與 `0.0` 視為相同、所有 NaN 視為相同，且只接受純量（含 float）。
- `all` 在空集合為 true，所以「最後三筆都失敗」要連個數一起檢查：`last_three.count() == 3 && last_three.all(r, …)`。
- `busiest` 的時段頭尾都算，也就是最早與最晚相差不超過時長；一樣多時取最早的一段。先依時間排序再找，因此不受傳入順序影響，步數只隨元素個數等比增加。時長是負數常數時為 E008，執行期算出負數時結果是空的。沒有時間的元素與其他函數一樣讀成 1970 年，會被當成同一個時間。
- `filter`、`first`、`last`、`tail`、`busiest`、`xs[i]` 保留 record 的 batch 索引，可以用在 `evidence`。

---

## 9. 內建函數

`[tz]` 是可省略的時區名稱。標示「常數」的參數必須是常數，在編譯規則時檢查。

### 9.1 字串

| 函數 | 說明 |
|---|---|
| `contains(s, sub)`、`starts_with(s, p)`、`ends_with(s, p)` | bool |
| `lower(s)`、`upper(s)`、`trim(s)` | Unicode 大小寫；trim 去除兩端空白 |
| `replace(s, from, to)` | 取代全部，純文字比對；from 為空是錯誤 |
| `split(s, sep)` | list&lt;string&gt;，保留空項目；sep 為空是錯誤 |
| `substring(s, start)`、`substring(s, start, len)` | 以字元計；start 為負從尾端算起；超出範圍自動收斂，起點收斂後才開始算 len；len 為負視為 0 |
| `concat(a, b, …)` | 至少兩個字串 |
| `length(x)` | string 為字元數，bytes、list、map 為元素數 |
| `matches(s, 常數 pattern)` | regex **搜尋**，要比對整串請寫 `^…$` |

`split` 的 sep 與 `replace` 的 from 若是空的常數，編譯時就是 E008；執行期才知道的話是 Function 錯誤。

### 9.2 日期時間

| 函數 | 說明 |
|---|---|
| `now()` | 本次求值時間 |
| `timestamp(s)` | 解析 RFC 3339；常數在編譯期檢查，執行期失敗為 Conversion 錯誤 |
| `from_seconds(n)`、`from_millis(n)`、`to_millis(ts)` | epoch 與 Timestamp 互轉 |
| `date(ts, [tz])` | 當天起點 |
| `year` `month` `day` `hour`（`ts, [tz]`） | int |
| `weekday(ts, [tz])` | 1 是週一，7 是週日 |
| `date_add(ts, n, 常數 unit, [tz])` | 日曆加減；目標月份沒有那一天時，取該月最後一天 |
| `date_diff(a, b, 常數 unit, [tz])` | `a - b`，往零捨去小數；day 以上依日曆，hour 以下依實際時間 |
| `format(ts, 常數 fmt, [tz])` | strftime 格式，例如 `"%Y-%m-%d"` |
| `total_seconds(d)` | duration 轉 float |

unit 可用：`"second"` `"minute"` `"hour"` `"day"` `"week"` `"month"` `"year"`。

時區名稱是常數時在編譯期檢查，寫錯是 E008；也可以來自欄位，查不到時是 Function 錯誤。`date_diff` 的 day 是「滿幾個日曆天」，不是日期相減；要算跨了幾個日期，兩邊先用同一個時區取 `date()`。

### 9.3 統計與分級

`unique`、`top` 見 §8。

`bucket(value, 常數邊界, 常數標籤)`：邊界嚴格遞增，標籤比邊界多一個，不符是 E008。邊界值屬於右側區間。

```text
bucket(x, [100, 500], ["low", "mid", "high"])
  x < 100 → low      100 <= x < 500 → mid      x >= 500 → high
```

value 是 NaN 時沒有合理的區間，為 Function 錯誤。

### 9.4 數學與轉型

| 函數 | 說明 |
|---|---|
| `abs(x)` | 型別不變；i64 最小值為溢位錯誤 |
| `round(x)`、`round(x, 常數位數)` | float；.5 遠離零；位數 0 到 15。以二進位浮點計算，`round(1.005, 2)` 是 1.0 |
| `ceil(x)`、`floor(x)`、`sqrt(x)`、`exp(x)`、`pow(x, y)` | float |
| `log(x)`、`log(x, base)` | 自然對數或指定底數；底數 2 與 10 用專門的算法，`log(1000, 10)` 剛好是 3 |
| `int(x)` | 接受數值（向零捨去）、string、enum、bool |
| `float(x)` | 接受數值、string |
| `string(x)` | 接受純量；enum 為名稱，未知編號為數字字串；timestamp 為 RFC 3339 |
| `bool(x)` | 接受 bool、string `"true"`／`"false"` |

輸入是有限值而結果不是（例如 `sqrt(-1)`、`log(0)`），是 NonFinite 錯誤。

`string(float)` 用最短的十進位寫法，整數值不帶小數點；duration 為 ISO 8601；bytes 必須是 UTF-8。

轉型失敗或超出範圍是 Conversion 錯誤。空字串轉數值也是失敗，所以讀 map 時要先確認：`has(p.params["n"]) ? int(p.params["n"]) : 0`。

---

## 10. 規則與型別的對應

每條規則會對它適用的每個 root type 各編譯一份 IR。

**有寫 `message`**：對列出的每個型別嚴格檢查，任何一個缺欄位都是 E003。

**沒寫 `message`**：套用全部 root type，缺欄位讀預設值。要決定預設值，必須知道該欄位的型別，因此分兩輪：

1. **蒐集**：對每個 root type 走訪一次 AST，遇到缺欄位不停止，只標記為未知並繼續；結果型別不受影響的運算（例如 `records[last.x]`、`xs.filter(x, 條件)`）仍保留結果型別，外層的欄位才查得到。把每個 AST 節點成功得到的型別記到 `observed[node]`。
2. **定案**：再對每個 root type 走訪一次。遇到缺欄位的節點 `n` 時：

| `observed[n]` | 結果 |
|---|---|
| 沒有任何型別 | E003 未知欄位，列出相近名稱。打錯字會在這裡被抓到 |
| 剛好一種 | 該節點編譯成這個型別的常數預設值；`has()` 為 false |
| 兩種以上 | E004，要求寫明 `message` |

同名欄位在不同型別間都存在但型別不同時，照各自的型別檢查；若其中一個因此型別不符，錯誤訊息要指出是哪個 message type，並建議寫明 `message`。

範例：

```text
acme.Login { string country }     acme.Order { string country; double amount }     acme.Ping { }

last.country == "TW"        → Login、Order 正常；Ping 讀到 ""，等於不命中
last.contry == "TW"         → E003，建議 country
last.amount > 100           → Order 正常；Login、Ping 讀到 0.0
last.amount < 100           → Login、Ping 永遠命中
```

最後一例是這個語意的必然結果。為了讓它看得見，`ReloadReport` 會列出每條規則在哪些型別上有哪些缺欄位（§15.3）。

---

## 11. 求值流程

一次 `eval(batch, options)`：

1. 取得目前快照，之後全程使用同一份。
2. 檢查 batch：空的回 `EmptyBatch`；型別不一致回 `MixedBatch`；不是 root type 回 `UnknownMessageType`。這三種是呼叫端錯誤，整次失敗。
3. 固定 `now` 與時區。
4. 依規則順序，對該型別的每條規則：
   1. 求值 `when`。第一次用到 `prev` 或 `records` 時才建立 group。
   2. 為 false：不輸出。
   3. 為 true：依相依順序求值 `emit`，再求值 `evidence`，產生 Hit。
   4. 任一步出錯：產生 RuleError，這條規則不產生 Hit，繼續下一條。
5. 回傳 `EvalResult`。

建立 group：先算 last 的 key，再逐筆比對，保留輸入順序。last 永遠在 group 內。因為是延後建立，只看 last 的規則不需要付出分組成本，也不會因為其他 record 的 `group_by` 出錯而失敗。

命中時 `Hit.key` 一定會求值 last 的 `group_by`，出錯時 `matched` 為 true、段落指向 `group_by`。`emit` 的 enum 在輸出時才轉成名稱，其他 emit 引用它時仍是 enum。

`let` 在第一次用到時求值並記住。裡面的錯誤一律指向該定義（巢狀時指向最內層），不論是哪一段用到它；`matched` 則看當時 `when` 是否已經成立。

`evidence` 結果轉成 batch 索引，遞增且不重複。空 list 的 `first()` 得到的空 record 沒有索引，會被略過。

<!-- api -->
```rust
#[derive(Clone, Debug, serde::Serialize)]
#[non_exhaustive]
pub struct EvalResult {
    /// 使用的快照版本
    pub version: u64,
    pub hits: Vec<Hit>,
    pub errors: Vec<RuleError>,
}

#[derive(Clone, Debug, serde::Serialize)]
#[non_exhaustive]
pub struct Hit {
    pub rule_id: Arc<str>,
    pub tags: Arc<[String]>,
    /// group_by 的值；沒寫 group_by 時為空
    pub key: Vec<OwnedValue>,
    pub emit: BTreeMap<Arc<str>, OwnedValue>,
    /// 輸入 batch 的索引
    pub evidence: Vec<usize>,
}
```

```json
{
  "version": 7,
  "hits": [{
    "rule_id": "export-after-fails",
    "tags": ["security", "ato"],
    "key": ["c-1", "u-42"],
    "emit": { "fails": 4, "level": "low" },
    "evidence": [0, 2, 3, 5]
  }],
  "errors": []
}
```

---

## 12. 錯誤模型

### 12.1 編譯錯誤

一次回報全部規則的全部錯誤，不在第一個就停。

<!-- api -->
```rust
#[derive(Clone, Debug, thiserror::Error)]
#[error("{rule_id}:{section}:{line}:{column}: {code:?} {message}")]
#[non_exhaustive]
pub struct CompileError {
    pub rule_id: String,
    pub section: Section,
    pub code: ErrorCode,
    pub line: u32,
    pub column: u32,
    pub span: Range<usize>,
    pub message: String,
    pub help: Option<String>,
    /// 出錯的那一行原始碼
    pub source_line: String,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Section {
    Rule,
    Message,
    GroupBy(usize),
    Let(String),
    When,
    Emit(String),
    Evidence,
}
```

`CompileErrors` 包住 `Vec<CompileError>`，`Display` 的輸出如下：

```text
error[E003]: acme.Order 沒有欄位 `amout`
  規則 big-spender，when 第 1 行第 6 欄
  |
1 | last.amout > 1000
  |      ^^^^^
  = 建議：你是否要找 `amount`？
```

| 代碼 | 意義 |
|---|---|
| E001 | 語法錯誤 |
| E002 | 未知識別字 |
| E003 | 未知欄位 |
| E004 | 缺欄位在不同型別間的型別不一致，需寫明 `message` |
| E005 | 型別不符，含未知 enum 名稱 |
| E006 | 未知函數或方法 |
| E007 | 參數個數或型別不符任何 overload |
| E008 | 常數參數無效（regex、格式、時區、單位、bucket） |
| E009 | 名稱遮蔽、使用保留字，或 `emit` 與 `let` 同名但值不同 |
| E010 | `let` 或 `emit` 循環引用 |
| E011 | 未登記的 message type |
| E012 | 規則 id 空白或重複 |
| E013 | 超出編譯期上限 |
| E014 | 該段落不可使用此名稱或結果型別 |
| E015 | 保留但未支援的語法 |

### 12.2 執行期錯誤

<!-- api -->
```rust
#[derive(Clone, Debug, serde::Serialize, thiserror::Error)]
#[error("{rule_id}:{section}:{line}:{column}: {kind}")]
#[non_exhaustive]
pub struct RuleError {
    pub rule_id: Arc<str>,
    pub section: Section,
    pub line: u32,
    pub column: u32,
    /// when 是否已經成立；true 代表錯在 emit 或 evidence
    pub matched: bool,
    pub kind: RuleErrorKind,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, thiserror::Error)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum RuleErrorKind {
    #[error("division by zero")]
    DivisionByZero,
    #[error("integer or time overflow")]
    Overflow,
    #[error("result is not a finite number")]
    NonFinite,
    #[error("conversion failed: {0}")]
    Conversion(String),
    #[error("function failed: {0}")]
    Function(String),
    #[error("record does not match schema: {0}")]
    Record(String),
    #[error("step limit exceeded")]
    StepLimit,
    #[error("string size limit exceeded")]
    StringLimit,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum EvalError {
    #[error("batch is empty")]
    EmptyBatch,
    #[error("record {index} is {actual}, expected {expected}")]
    MixedBatch { index: usize, expected: String, actual: String },
    #[error("{0} is not a registered message type")]
    UnknownMessageType(String),
    #[error("unknown rule {0}")]
    UnknownRule(String),
}
```

`RuleError` 的 JSON，有內容的列舉值寫成單一欄位的物件：

```json
{ "rule_id": "order-spike", "section": { "emit": "ratio" }, "line": 1, "column": 1,
  "matched": true, "kind": "division_by_zero" }
{ "rule_id": "uses-score", "section": "when", "line": 1, "column": 1,
  "matched": false, "kind": { "record": "score: expected string, found int" } }
```

library 內不可因為規則內容或資料而 panic。自訂函數的 panic 不攔截，會往上傳給呼叫端。

---

## 13. 資源上限

<!-- api -->
```rust
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Limits {
    /// 單一運算式原始碼長度，預設 64 KiB
    pub max_source_len: usize,
    /// 運算式巢狀深度，預設 64
    pub max_depth: usize,
    /// 每條規則每次求值的步數，預設 1_000_000
    pub max_steps: u64,
    /// 單一字串結果的位元組數，預設 1 MiB
    pub max_string_len: usize,
}
```

- 步數：每求值一個 IR 節點算 1 步，集合每走訪一個元素算 1 步，建立 group 每筆算 1 步。同一條規則的各段落共用額度。
- 深度依 parser 產生的樹計算並在 parser 就檢查，因此 parser、檢查器與求值器的遞迴都有上界。`&&`、`||` 以多子節點表示，長串條件不會累積深度。引用 `let` 時，定義本身的深度也算在內，因為求值時會接著遞迴。
- regex 編譯大小上限 1 MiB，超過是 E008。
- 字串上限對每個函數的結果都會檢查；`+`、`replace`、`concat` 會先算出長度，超過就不配置記憶體。

---

## 14. 函數擴充

### 14.1 純量函數

<!-- api -->
```rust
pub trait Function: Send + Sync {
    fn signature(&self) -> Signature;

    /// args 的個數與型別已依 signature 檢查並轉型。
    fn call<'a>(&self, cx: &CallCx<'_>, args: &[Value<'a>]) -> Result<Value<'a>, FunctionError>;

    /// 編譯規則時呼叫一次。常數參數為 Some，其餘為 None。
    /// 回傳 Some 會取代原函數；回傳 Err 是 E008。
    fn specialize(&self, consts: &[Option<Value<'static>>]) -> Result<Option<Arc<dyn Function>>, FunctionError> {
        let _ = consts;
        Ok(None)
    }
}

#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub struct CallCx<'c> {
    pub now: jiff::Timestamp,
    pub tz: &'c jiff::tz::TimeZone,
    /// 可能產生很長字串的函數，要在配置記憶體之前自己先檢查
    pub max_string_len: usize,
}

impl<'c> CallCx<'c> {
    /// 字串上限為預設值；只在單獨測試函數時需要自己建立
    pub fn new(now: jiff::Timestamp, tz: &'c jiff::tz::TimeZone) -> Self;
}

/// 求值時逐一對應到同名的 RuleErrorKind；Failed 與 Argument 對應 Function。
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum FunctionError {
    #[error("{0}")]
    Failed(String),
    #[error("{0}")]
    Conversion(String),
    #[error("integer or time overflow")]
    Overflow,
    #[error("result is not a finite number")]
    NonFinite,
    #[error("string size limit exceeded")]
    StringLimit,
    /// specialize 用它指明是哪個參數有問題，E008 就會標在該參數上
    #[error("{message}")]
    Argument { index: usize, message: String },
}
```

內建函數也用同一個 trait 實作，因此自訂函數能回報的錯誤種類與內建函數相同。例外是需要泛型或接受 enum 的 `int`、`float`、`string`、`bool`、`length`、`has`，由檢查器直接處理。

```rust
struct Risk;

impl Function for Risk {
    fn signature(&self) -> Signature {
        Signature::new("risk").overload([Type::Float, Type::String], Type::Float)
    }

    fn call<'a>(&self, _cx: &CallCx<'_>, args: &[Value<'a>]) -> Result<Value<'a>, FunctionError> {
        let [Value::Float(amount), Value::Str(country)] = args else {
            unreachable!("checked by signature")
        };
        Ok(Value::Float(if country == "XX" { amount * 2.0 } else { *amount }))
    }
}
// 規則：risk(last.amount, last.country) > 500
```

### 14.2 聚合函數

<!-- api -->
```rust
pub trait Aggregate: Send + Sync {
    type State;

    /// 第一個參數是每個元素的值，其餘是額外參數。
    fn signature(&self) -> Signature;
    fn init(&self, cx: &CallCx<'_>, extra: &[Value<'_>]) -> Result<Self::State, FunctionError>;
    fn step(&self, state: &mut Self::State, item: Value<'_>) -> Result<(), FunctionError>;
    fn finish(&self, state: Self::State) -> Result<Value<'static>, FunctionError>;
}
// 規則：records.percentile(r, r.amount, 95) > 300
```

`Aggregate` 有關聯型別，不能直接做成 trait object。crate 內部用 `DynAggregate` 包一層，把整個走訪放進 `run`，state 留在 stack 上，不需要 `Any`，也不要求 `State: 'static`：

```rust
trait DynAggregate: Send + Sync {
    fn signature(&self) -> Signature;
    fn run<'a>(
        &self,
        cx: &CallCx<'_>,
        extra: &[Value<'a>],
        next: &mut dyn FnMut() -> Result<Option<Value<'a>>, RuleErrorKind>,
    ) -> Result<Value<'a>, RuleErrorKind>;
}

impl<A: Aggregate> DynAggregate for A { /* init → 迴圈 step → finish */ }
```

### 14.3 Signature 與解析規則

<!-- api -->
```rust
#[derive(Clone, Debug)]
pub struct Signature { /* 私有欄位 */ }

impl Signature {
    pub fn new(name: impl Into<Arc<str>>) -> Self;
    pub fn overload(self, params: impl Into<Vec<Type>>, ret: Type) -> Self;
    /// 固定參數之後可再接任意個同型別參數
    pub fn variadic(self, params: impl Into<Vec<Type>>, rest: Type, ret: Type) -> Self;
}
```

- overload 依序比對：先找型別完全相同的，再找經 Int／UInt → Float 轉型後相符的。都沒有就是 E007，並列出可用的 overload。
- 參數與回傳型別不可以是 Enum、Message、Map，在 `Env::build` 時檢查。enum 先用 `string()` 或 `int()` 轉換。
- 函數名稱必須是合法識別字，且與所有內建函數、集合方法、保留字、其他自訂函數都不重複，否則 `EnvError`。
- 同一個聚合的 overload，額外參數個數不可以相差 2，否則無法分辨直接形式與 lambda 形式。
- 函數回傳的值若與宣告型別不符，求值時回報 Function 錯誤。

---

## 15. 公開 API

### 15.1 值

<!-- api -->
```rust
#[derive(Clone)]
#[non_exhaustive]
pub enum Value<'a> {
    Bool(bool),
    Int(i64),
    UInt(u64),
    Float(f64),
    Str(Cow<'a, str>),
    Bytes(Cow<'a, [u8]>),
    Timestamp(jiff::Timestamp),
    Duration(jiff::SignedDuration),
    /// 編號；所屬 enum 由運算式的型別得知
    Enum(i32),
    Message(MessageRef<'a>),
    List(ListRef<'a>),
    Map(MapRef<'a>),
}

/// 可脫離 batch 生命週期的結果值。
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
#[serde(untagged)]
#[non_exhaustive]
pub enum OwnedValue {
    Bool(bool),
    Int(i64),
    UInt(u64),
    Float(f64),
    String(String),
    Bytes(Vec<u8>),
    /// RFC 3339
    Timestamp(#[serde(serialize_with = "ser_display")] jiff::Timestamp),
    /// ISO 8601，例如 PT1H30M
    Duration(#[serde(serialize_with = "ser_display")] jiff::SignedDuration),
    List(Vec<OwnedValue>),
}
```

`MessageRef`、`ListRef`、`MapRef` 是不透明型別，內部表示：

| 型別 | 表示 |
|---|---|
| `MessageRef` | `Record { msg: &dyn Record, index: Option<u32> }` 或 `Empty` |
| `ListRef` | 自有的 `Arc<[Value]>`，或借用的 `&dyn ListAccess` 加元素型別 |
| `MapRef` | 借用的 `&dyn MapAccess` 加值型別，或 `Empty` |

其他資料後端用 `MessageRef::new`、`ListRef::new`、`ListRef::from_values`、`MapRef::new` 建立。讀取時核心會再比對一次值與宣告型別，後端寫錯只會得到 Record 錯誤。

`Empty` 是必要的：prost-reflect 對未設定的 message 欄位只能給出暫時的 owned 預設值，無法借用，所以由核心直接合成預設值。

### 15.2 Schema 與 Record

<!-- api -->
```rust
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct FieldDef {
    pub name: Arc<str>,
    pub number: u32,
    pub ty: Type,
    pub has_presence: bool,
    /// proto2 自訂預設值
    pub default: Option<OwnedValue>,
}

pub trait Record: Send + Sync {
    fn type_name(&self) -> Cow<'_, str>;

    /// 可覆寫以避免配置字串。
    fn is_type(&self, name: &str) -> bool {
        self.type_name() == name
    }

    /// 沒有值時回傳 None。沒有 presence 的欄位，值等於預設值也算沒有值。
    fn get<'a>(&'a self, field: &'a FieldDef) -> Result<Option<Value<'a>>, RecordError>;
}

pub trait ListAccess: Send + Sync {
    fn len(&self) -> usize;
    fn get<'a>(&'a self, index: usize, elem: &'a Type) -> Result<Option<Value<'a>>, RecordError>;
}

pub trait MapAccess: Send + Sync {
    fn len(&self) -> usize;
    fn get<'a>(&'a self, key: &Value<'_>, value: &'a Type) -> Result<Option<Value<'a>>, RecordError>;
}
```

`&R` 也實作 `Record`（包括 `&dyn Record`），所以 batch 可以是一組引用，不必複製 message。

其他的建構與查詢方法（`FieldDef::new`、`Type::list`、`Schema::message`、`MessageDef`、`EnumDef` 等）見 rustdoc。

`Schema` 是純資料，不依賴 prost。可以由 `DescriptorPool` 產生，也可以用 builder 手動建立（供其他後端與單元測試使用）。

<!-- api -->
```rust
impl Schema {
    pub fn builder() -> SchemaBuilder;
    /// roots 是可當 batch 的型別；它們引用到的型別會自動納入。
    #[cfg(feature = "prost-reflect")]
    pub fn from_descriptor_pool(pool: prost_reflect::DescriptorPool, roots: &[&str]) -> Result<Schema, SchemaError>;
    pub fn roots(&self) -> impl Iterator<Item = &str>;
}

impl SchemaBuilder {
    pub fn message(self, full_name: &str, fields: Vec<FieldDef>) -> Self;
    pub fn enumeration(self, full_name: &str, values: &[(&str, i32)]) -> Self;
    pub fn root(self, full_name: &str) -> Self;
    pub fn build(self) -> Result<Schema, SchemaError>;
}
```

root type 必須明確登記。`DescriptorPool` 通常含有大量巢狀型別與 `google.protobuf.*`，若全部當成 root，沒寫 `message` 的規則會對它們全部編譯。

**prost 後端的實作要點**（皆已用原型驗證）：

- 欄位以編號存取。建立 schema 時就把 `FieldDescriptor` 存進 `FieldDef`，讀取時直接使用；已設定的欄位一定得到 `Cow::Borrowed`。
- 讀取時不使用 `*_by_number`：它每次都複製 descriptor，會改動 `DescriptorPool` 共用的引用計數，多執行緒時互相等待，共用一個引擎反而比單執行緒慢。`cargo bench` 的 `eval_shared_100` 與 `decode_shared_100` 用來發現這種問題。
- 解碼時的複製發生在 prost-reflect 內部，無法避免，所以每個執行緒各用一份內容相同的 `DescriptorPool`：第一次解碼時建立，只包含 root type 引用到的 proto 檔，最多和 CPU 核心數一樣多份。型別引用到 `google.protobuf.Any` 或有 extension 時，只留一部分會改變結果，仍共用原本的一份。
- `DynamicMessage` 的 `==` 也會比較 descriptor 是不是同一份，因此不同執行緒解碼的 message 內容相同也不相等。引擎只比對型別名稱，不受影響。
- prost-reflect 的 descriptor 遇到遞迴型別，印出時會無限遞迴，所以 `Schema` 與 `FieldDef` 的 `Debug` 省略它。
- `descriptor()` 回傳 owned 值，無法借出 `&str`，所以 `type_name` 回傳 `Cow`，並覆寫 `is_type`。
- 轉換時同時比對 `Type` 與實際的 `prost_reflect::Value`，不符回 `RecordError`，不可 panic。這是 hot reload 的必要條件，見 §15.4。
- `MapKey` 區分 I32／I64 與 U32／U64，`Type` 不區分。查詢 Int key 時要兩種寬度都試。

### 15.3 Env、RuleSet、Engine

<!-- api -->
```rust
impl Env {
    pub fn builder() -> EnvBuilder;
    /// 只編譯不啟用，適合在 CI 檢查規則。
    pub fn compile(&self, rules: Vec<Rule>) -> Result<RuleSet, CompileErrors>;
}

impl EnvBuilder {
    pub fn schema(self, schema: Schema) -> Self;
    pub fn function(self, f: impl Function + 'static) -> Self;
    pub fn aggregate<A: Aggregate + 'static>(self, a: A) -> Self;
    pub fn limits(self, limits: Limits) -> Self;
    pub fn build(self) -> Result<Env, EnvError>;
}

impl Engine {
    pub fn new(env: Env, rules: Vec<Rule>) -> Result<Engine, CompileErrors>;
    pub fn eval<R: Record>(&self, batch: &[R], options: &EvalOptions) -> Result<EvalResult, EvalError>;
    pub fn explain<R: Record>(&self, rule_id: &str, batch: &[R], options: &EvalOptions) -> Result<Explanation, EvalError>;
    pub fn snapshot(&self) -> Arc<RuleSet>;
    pub fn reload(&self, rules: Vec<Rule>) -> Result<ReloadReport, CompileErrors>;
    pub fn reload_with(&self, schema: Schema, rules: Vec<Rule>) -> Result<ReloadReport, CompileErrors>;
}

impl RuleSet {
    pub fn version(&self) -> u64;
    pub fn report(&self) -> &ReloadReport;
    pub fn eval<R: Record>(&self, batch: &[R], options: &EvalOptions) -> Result<EvalResult, EvalError>;
    pub fn explain<R: Record>(&self, rule_id: &str, batch: &[R], options: &EvalOptions) -> Result<Explanation, EvalError>;
    /// 用這份快照的 schema 解碼一個 root type。
    /// schema 不是由 DescriptorPool 建立、不是 root type、內容不合法時回傳 Err。
    #[cfg(feature = "prost-reflect")]
    pub fn decode(&self, type_name: &str, bytes: &[u8]) -> Result<prost_reflect::DynamicMessage, DecodeError>;
}

impl EvalOptions {
    pub fn new() -> Self;
    pub fn now(self, now: jiff::Timestamp) -> Self;
    pub fn tz(self, tz: jiff::tz::TimeZone) -> Self;
    pub fn tz_name(self, name: &str) -> Result<Self, UnknownTimeZone>;
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
#[non_exhaustive]
pub struct ReloadReport {
    pub version: u64,
    pub rules: Vec<RuleReport>,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
#[non_exhaustive]
pub struct RuleReport {
    pub rule_id: String,
    /// 適用的型別，以及該型別上讀成預設值的缺欄位
    pub applies_to: BTreeMap<String, Vec<String>>,
}
```

`Env::compile` 產生的 `RuleSet` 版本為 0；`Engine` 啟用的版本從 1 開始遞增，失敗的 reload 不佔用版本號。`Engine`、`Env`、`RuleSet` 都是 `Send + Sync`。

使用範例：

```rust
let pool = DescriptorPool::decode(fds_bytes)?;
let schema = Schema::from_descriptor_pool(pool, &["acme.AuditEvent", "acme.Order"])?;
let env = Env::builder().schema(schema).function(Risk).aggregate(Percentile).build()?;
let engine = Engine::new(env, rules)?;

let rules = engine.snapshot();
let batch = payloads.iter()
    .map(|b| rules.decode("acme.AuditEvent", b))
    .collect::<Result<Vec<_>, _>>()?;
let result = rules.eval(&batch, &EvalOptions::new().tz_name("Asia/Taipei")?)?;
```

### 15.4 Hot reload

1. 取得 reload 鎖，讓同時發生的 reload 依序執行。求值不需要這個鎖。
2. 編譯新的 `RuleSet`。失敗就回傳 `CompileErrors`，現行快照與版本不變。
3. 版本加一，以 `ArcSwap` 切換。進行中的求值握有舊快照，會用舊版跑完。

`reload_with` 沿用原本的函數與上限，只替換 schema；成功後，之後的 `reload` 也使用新的 schema。編譯完成前，求值一律使用舊快照，不會等待。自訂函數在編譯時 panic 會往上傳，但不影響現行快照，也不影響之後的 reload。

schema 替換後，可能還有用**舊 schema 解碼**的 message 送進來。欄位以編號存取，型別沒變就照常運作，欄位有沒有 presence 以新的 schema 為準；型別改變時，用到該欄位的規則回報 Record 錯誤，不會誤讀。要完全避免，就像 §15.3 的範例，用同一份 snapshot 解碼並求值。

---

## 16. Explain

`explain` 對一條規則求值，並記錄每個運算式節點的值。走的是同一個求值器，差別只在傳入的追蹤器，因此結論必定與 `eval` 相同。它比 `eval` 慢很多，只適合用來除錯。

<!-- api -->
```rust
#[derive(Clone, Debug, serde::Serialize)]
#[non_exhaustive]
pub struct Explanation {
    pub rule_id: Arc<str>,
    pub outcome: Outcome,
    /// group 內的 batch 索引；沒有用到 group 時為 None
    pub group: Option<Vec<usize>>,
    /// 規則不適用於這個型別時為空
    pub sections: Vec<ExplainSection>,
}

#[derive(Clone, Debug, serde::Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Outcome {
    Hit(Hit),
    Miss,
    Error(RuleError),
}

#[derive(Clone, Debug, serde::Serialize)]
#[non_exhaustive]
pub struct ExplainSection {
    pub section: Section,
    pub root: ExplainNode,
}

#[derive(Clone, Debug, serde::Serialize)]
#[non_exhaustive]
pub struct ExplainNode {
    /// 對應的原始碼片段，併成一行
    pub source: String,
    /// lambda 主體是對哪個元素求值，例如 `p = #3`
    pub element: Option<String>,
    pub result: NodeResult,
    /// 以 lambda 走訪集合的統計
    pub scan: Option<Scan>,
    pub children: Vec<ExplainNode>,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum NodeResult {
    Value(String),
    /// 這個 message type 沒有這個欄位，讀成預設值
    Missing(String),
    /// 沒有求值：短路、沒走到的分支，或前面已經出錯
    Skipped,
    /// 內層出錯，所以沒有結果
    Aborted,
    /// 錯誤發生在這裡，整份說明最多一個
    Error(RuleErrorKind),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[non_exhaustive]
pub struct Scan {
    pub visited: usize,
    /// 條件成立的個數；lambda 不是條件時為 None
    pub matched: Option<usize>,
    /// 走訪過但沒有列在 children 的個數
    pub omitted: usize,
}
```

`Display` 輸出縮排文字。以 §4 的 `export-after-fails` 為例，一小時內只有一次失敗：

```text
export-after-fails: MISS
同組 4 筆：#0 #1 #2 #3
when: last.type == "EXPORT" && recent_fails.count() > 3 → false
  last.type == "EXPORT" → true
    last.type → EXPORT
  recent_fails.count() > 3 → false
    recent_fails.count() → 1
      recent_fails → [#2]
let.recent_fails: prev.filter(p, p.type == "LOGIN_FAIL" && p.ts >= now() - 1h) → [#2]（走訪 3 個，1 個成立）
  p = #0 → false
    p.type == "LOGIN_FAIL" → true
      p.type → LOGIN_FAIL
    p.ts >= now() - 1h → false
      p.ts → 2026-03-01T10:30:00Z
      now() - 1h → 2026-03-01T11:00:00Z
        now() → 2026-03-01T12:00:00Z
  p = #1 → false
    p.type == "LOGIN_FAIL" → false
      p.type → LOGIN_OK
    p.ts >= now() - 1h（沒有求值）
  p = #2 → true
    p.type == "LOGIN_FAIL" → true
      p.type → LOGIN_FAIL
    p.ts >= now() - 1h → true
      p.ts → 2026-03-01T11:30:00Z
      now() - 1h → 2026-03-01T11:00:00Z
        now() → 2026-03-01T12:00:00Z
group_by[0]（msg = #3）: msg.company_id → ""
group_by[1]（msg = #3）: msg.user_id → "u-42"
```

- 段落依 `when`、`emit`、`evidence`、`let`、`group_by` 排列，只列出有求值的。`let` 的明細放在它自己的段落，引用處只顯示值。
- record 寫成 `#索引`。message 裡的 list 沒有索引，元素寫成 `i = acme.Item[0]`。
- 常數、`last`、`prev`、`records` 與檢查器補上的轉型不列出，因為看原始碼就知道。
- 每次走訪集合只列出前 10 個元素，整份說明最多 1000 個。讓 `any`、`all` 停下來的元素與出錯的元素，不論排在第幾個都會列出。
- 分組時每筆都要求值 `group_by`，只列出最後一筆與出錯的那筆。
- 原始碼片段與字串值最多 200 個字元，超過的以 `…` 截斷。

追蹤器以泛型參數傳入，`eval` 使用的空實作在編譯後沒有額外成本。

---

## 17. 測試策略

| 層級 | 內容 |
|---|---|
| 單元測試 | 各模組；`check` 與 `eval` 用手動建立的 `Schema` 與測試用 `Record`，不依賴 protobuf |
| 公開 API | `tests/engine.rs`、`tests/reload.rs`；`tests/fixtures` 的規則與資料也由這裡執行 |
| 語意表 | `tests/semantics.rs`：運算式、輸入、預期結果的表格，涵蓋 §6 至 §9 每一條規則與附錄 A 每一列；內建函數缺少案例時測試會失敗 |
| 編譯錯誤 | `tests/compile_errors.rs`：每個錯誤代碼至少一例，檢查代碼、位置與建議；缺少案例時測試會失敗 |
| 使用者文件 | `tests/docs.rs` 執行 `LANGUAGE.md`、`MIGRATION.md`、`README.md` 的規則與運算式，並檢查連結；README 的 Rust 程式碼與 rustdoc 範例由 doctest 執行 |
| prost 整合 | `protox` 在測試時編譯 `.proto`，不需要安裝 `protoc` |
| 屬性測試 | 任意字串輸入 parser 不 panic；依型別產生的合法規則求值不 panic，且 prost 後端與測試用 `Record` 結果相同；分組與簡單的參考實作一致；`explain` 的結論等於 `eval`；數值比較與 i128／有理數參考實作一致 |
| 並行 | 多執行緒邊 `eval` 邊 `reload`，每個結果都對應單一版本 |
| benchmark | 300 條規則 × batch 大小 1、10、100、1000；另測解碼與編譯 300 條的時間。只當基準，不設門檻；結果見 [BENCHMARK.md](BENCHMARK.md) |

共同檢查指令：

```bash
cargo fmt --check && cargo clippy --all-targets --all-features -- -D warnings && cargo test --all-features && cargo test --no-default-features
```

---

## 18. 後續版本

### 18.1 外傳變數

已討論過的方向，實作時沿用：先在 Env 宣告名稱與型別；求值時可以傳值，也可以傳運算式（如 `date(now()) - 7d`）；運算式只能使用函數與其他變數，不能存取 record；編譯結果以字串為 key 快取。

沒傳值時**不要**自動退回讀 `last` 的同名欄位：`last.company_id == $company_id` 會變成永遠成立，漏傳時會命中所有公司的資料。需要後備欄位時應逐一宣告。

在這之前，用 `group_by: msg.company_id` 或 `p.company_id == last.company_id` 隔離不同公司的資料。

### 18.2 效能

依 [BENCHMARK.md](BENCHMARK.md) 的結果，建議順序：

1. 相同 `group_by` 的規則共用分組。
2. 相同子運算式只算一次。
3. 以 `last` 的等值條件建立索引，略過不可能命中的規則。
4. 從原始 bytes 只解碼用到的欄位（新增一個 `Record` 實作）。

batch 通常只有幾筆時，第 3 項應排第一；許多規則的聚合完全相同時，第 2 項應排第一。

### 18.3 其他

原生 prost struct 後端、檢查規則的 CLI、Decimal 型別。

---

## 附錄 A：filter-dsl 對照

| filter-dsl | protorule |
|---|---|
| `AND(a, b)` `OR(a, b)` `NOT(a)` | `a && b` `a \|\| b` `!a` |
| `EQ` `NEQ` `GT` `GTE` `LT` `LTE` | `==` `!=` `>` `>=` `<` `<=` |
| `ADD` `SUBTRACT` `MULTIPLY` `DIVIDE` `MOD` | `+` `-` `*` `/` `%` |
| `EVENT("x")` `PARAM("x")` `PROFILE("x")` `VISIT("x")` | 直接存取欄位：`last.x`、`p.params["x"]` |
| `COUNT("條件")` | `records.count(r, 條件)` |
| `SUM` `AVG` `MIN` `MAX` | 同名集合方法，明寫要加總的欄位 |
| `IF("條件")` `WHERE(c, "條件")` | `records.filter(r, 條件)` |
| `BY(field)` | `group_by`，或 `records.unique(r, r.field)` |
| `UNIQUE(c)`、`TOP(c, "p", n)` | `c.unique()`、`c.top(x, x.p, n)`。`top` 一律回傳 list |
| `NOW()` `WEEKDAY(t)` `YEAR` `MONTH` `DAY_OF_MONTH` | `now()` `weekday(t)` `year` `month` `day` |
| `ACTION_TIME()` | 事件自己的時間欄位，例如 `r.ts` |
| `DATE_FORMAT(t, "yyyy-MM-dd")` | `format(t, "%Y-%m-%d")`，**格式語法不同** |
| `DATE_DIFF(a, b, "D")` | `date_diff(a, b, "day")`。月與年依日曆，不是 30／365 天近似 |
| `IN_RECENT_DAYS(30)`、`FROM`／`TO` | `r.ts >= now() - 30d`，沒有隱含的時間範圍 |
| `IS_RECURRING("login", 3, 90)` | `records.count(r, r.name == "login" && r.ts >= now() - 90d) >= 3` |
| `REGEX_MATCH(s, "a+")` | `matches(s, "^a+$")`。**原本是整串比對，現在是搜尋** |
| `CONTAINS` `STARTS_WITH` `ENDS_WITH` `UPPER` `LOWER` `TRIM` `REPLACE` `SPLIT` `SUBSTRING` `LENGTH` `CONCAT` | 同名小寫 |
| `ABS` `ROUND` `CEIL` `FLOOR` `POW` `SQRT` `LOG` `EXP` | 同名小寫 |
| `TO_NUMBER` `TO_STRING` `TO_BOOLEAN` | `int()` 或 `float()`、`string()`、`bool()` |
| `BUCKET(v, 區間)` | `bucket(v, [邊界], [標籤])` |
| `CONVERT_UNIT`、`REVERSE` | 未內建，需要時寫自訂函數 |

行為差異：filter-dsl 對單筆求值失敗會默默略過，protorule 會讓該規則回報錯誤。

## 附錄 B：fixture proto

文件與測試共用的 schema：

```proto
syntax = "proto3";
package acme;

import "google/protobuf/duration.proto";
import "google/protobuf/timestamp.proto";
import "google/protobuf/wrappers.proto";

enum EventType {
  EVENT_TYPE_UNSPECIFIED = 0;
  LOGIN_OK = 1;
  LOGIN_FAIL = 2;
  EXPORT = 3;
}

message Geo {
  string country = 1;
  string city = 2;
}

message AuditEvent {
  string company_id = 1;
  string user_id = 2;
  EventType type = 3;
  google.protobuf.Timestamp ts = 4;
  Geo geo = 5;
  map<string, string> params = 6;
  optional int32 score = 7;
  uint64 bytes_out = 8;
  google.protobuf.Duration elapsed = 9;
  google.protobuf.StringValue note = 10;
  map<int32, string> codes = 11;
}

message Item {
  string sku = 1;
  int32 qty = 2;
  double price = 3;
}

message Order {
  string company_id = 1;
  string user_id = 2;
  google.protobuf.Timestamp ts = 3;
  double amount = 4;
  string country = 5;
  repeated Item items = 6;
  oneof payment {
    string card = 7;
    int64 points = 8;
  }
}

message Ping {
  string host = 1;
}
```
