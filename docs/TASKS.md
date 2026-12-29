# protorule 任務清單

設計依據：[DESIGN.md](DESIGN.md)。文中 `§` 指設計文件的章節。

## 使用方式

1. 依編號順序做。每個任務只依賴前面的任務，做完時整個專案都能編譯、測試全過。
2. 一個任務一個 commit，訊息以任務編號開頭，例如 `T09: parser`。
3. 完成條件全部打勾，且共同檢查通過，才算完成：

```bash
cargo fmt --check && cargo clippy --all-targets --all-features -- -D warnings && cargo test --all-features && cargo test --no-default-features
```

4. 實作時發現設計有問題，先改 DESIGN.md 再改程式，兩者放在同一個 commit。

規模：S 小、M 中、L 大，只是相對比較。

## 總覽

| 里程碑 | 任務 | 完成後可以做到 |
|---|---|---|
| M0 骨架 | T01–T02 | 空專案通過檢查，測試用 proto 可用 |
| M1 資料模型 | T03–T06 | 從 protobuf message 讀出具型別的值 |
| M2 語法 | T07–T09 | 規則字串變成 AST，錯誤有位置 |
| M3 型別檢查 | T10–T14 | 規則變成 IR，所有編譯錯誤都抓得到 |
| M4 求值 | T15–T17 | **第一條規則從頭跑到尾** |
| M5 內建函數 | T18–T21 | 函數庫齊全 |
| M6 引擎 | T22–T24 | 公開 API、hot reload、explain |
| M7 驗證與交付 | T25–T29 | 語意測試、benchmark、文件 |

可以平行進行的部分：T03–T06 與 T07–T09 互不相依；T18、T19、T20、T21 互不相依。

```text
T01 ─ T02 ─┬─ T03 ─ T04 ─ T05 ─ T06 ───────────────┐
           └─ T07 ─ T08 ─ T09 ─┐                    │
                    T05 ───────┴─ T10 ─ T11 ─ T12 ─ T13 ─ T14
                                                    │
                    T15 ─ T16 ─ T17 ◄───────────────┘
                                 ├─ T18, T19, T20, T21
                                 └─ T22 ─ T23 ─ T24 ─ T25 … T29
```

---

## M0 骨架

### T01 建立 crate　`S`

依賴：無　｜　設計：§3.2、§3.3

- [x] `Cargo.toml`：`name = "protorule"`、`version = "0.1.0"`、`edition = "2024"`、`rust-version = "1.101"`、`license = "MIT"`、`publish = false`
- [x] 相依套件依 §3.3，`serde` 開 `derive` 與 `rc`；`prost` 與 `prost-reflect` 設為 optional，feature `prost-reflect = ["dep:prost", "dep:prost-reflect"]`，`default = ["prost-reflect"]`
- [x] `[lints]`：`unsafe_code = "forbid"`、`missing_docs = "warn"`、clippy 的 `unwrap_used` 與 `panic` 設為 warn（測試內放行）
- [x] `src/lib.rs`、`LICENSE`、`.gitignore`；§3.2 的模組檔隨各任務建立
- [x] CI 設定：以 `rust-toolchain.toml` 指定的 Rust 1.101.0 執行共同檢查

完成條件：

- [x] 共同檢查通過
- [x] `cargo tree --no-default-features -e normal` 不含 `prost`

### T02 測試用 schema 與輔助函數　`S`

依賴：T01　｜　設計：附錄 B、§17

- [x] `tests/fixtures/acme.proto`：照抄附錄 B
- [x] `tests/common/mod.rs`：用 `protox` 編譯成 `DescriptorPool`，以 `OnceLock` 快取
- [x] 輔助函數 `audit(json)`、`order(json)`、`ping(json)`，回傳 `DynamicMessage`。dev-dependency 的 `prost-reflect` 要開 `serde` feature
- [x] 需要 prost 的整合測試在 `Cargo.toml` 設 `required-features = ["prost-reflect"]`

完成條件：

- [x] 測試 `fixtures_load`：三種 message 都能由 JSON 建立並讀回欄位

---

## M1 資料模型

### T03 Schema　`M`

依賴：T01　｜　設計：§6.1、§6.3、§15.2

檔案：`src/schema.rs`

- [x] `Type` 與 `Display`：小寫顯示，例如 `list<string>`、`map<int, string>`、`acme.Geo`
- [x] `FieldDef`、`MessageDef`、`EnumDef`、`Schema`、`SchemaBuilder`、`SchemaError`
- [x] `FieldDef` 以 `Arc` 保存，IR 之後會直接持有它
- [x] `build()` 檢查：引用的 message 與 enum 都存在、欄位名稱與編號不重複、至少一個 root、map key 型別合法、enum 至少一個成員
- [x] 查詢：依名稱找 message、欄位、enum 名稱與編號互查
- [x] 相近名稱建議函數 `suggest(name, candidates)`：編輯距離不超過 2，且不超過名稱長度的三分之一（至少允許 1）

完成條件：

- [x] 遞迴 message（自己引用自己）可以建立
- [x] 每種 `SchemaError` 都有測試
- [x] `suggest("amout", …)` 得到 `amount`；`suggest("x", …)` 不會亂猜

### T04 Value　`M`

依賴：T03　｜　設計：§6.3、§15.1

檔案：`src/value.rs`

- [x] `Value<'a>`、`OwnedValue`、`MessageRef`、`ListRef`、`MapRef`
- [x] `ListRef`：`len`、`get(i)`、`iter`；自有與借用兩種表示行為一致
- [x] `default_value(ty, schema)`：依 §6.3；Message 得到 `MessageRef::Empty`，enum 得到它的預設成員
- [x] `read_field(msg, field, default)`：統一處理「沒有值就給預設值」，`Empty` 讀任何欄位都是預設值，proto2 自訂預設值優先
- [x] `Value` 轉 `OwnedValue`；`OwnedValue` 的 serde（Timestamp 為 RFC 3339、Duration 為 ISO 8601）
- [x] 內部用 `Key`：可 `Eq + Hash`，把 `-0.0` 與 `0.0`、所有 NaN 正規化

完成條件：

- [x] 每種 `Type` 的預設值都有測試
- [x] `OwnedValue` 的 JSON 輸出符合 §11 範例
- [x] `Value<'static>` 是 `Send + Sync`

### T05 Record trait 與測試後端　`S`

依賴：T04　｜　設計：§15.2

檔案：`src/record/mod.rs`、`src/record/testing.rs`（`#[cfg(test)]`）

- [x] `Record`、`ListAccess`、`MapAccess`、`RecordError`，都必須可以當 trait object
- [x] `TestRecord`：以欄位編號存值的簡單實作，支援巢狀 message、list、map。T11–T17 的單元測試都用它，不依賴 protobuf
- [x] `test_schema()`：手動建立與附錄 B 等價的 `Schema`

完成條件：

- [x] 透過 `&dyn Record` 能讀到巢狀欄位、list 元素與 map 值
- [x] `--no-default-features` 也能跑這些測試

### T06 prost-reflect 後端　`M`

依賴：T02、T05　｜　設計：§6.2、§15.2

檔案：`src/record/prost.rs`、`tests/prost_backend.rs`

- [x] `Schema::from_descriptor_pool`：從 roots 遞迴收集引用到的型別；依 §6.2 對應，處理 Timestamp、Duration 與包裝型別；保留 pool 供之後解碼
- [x] `impl Record for DynamicMessage`：依 §15.2 的實作要點，覆寫 `is_type`
- [x] `impl ListAccess for Vec<prost_reflect::Value>`、`impl MapAccess for HashMap<MapKey, prost_reflect::Value>`
- [x] 包裝型別要讀出內層欄位 1；有設定但內層為預設值時算「有值」

容易出錯的地方：

- `map<int32, …>` 的 key 是 `MapKey::I32`，查詢時 I32 與 I64 都要試，U32 與 U64 同理
- Timestamp 的 `nanos` 或 `seconds` 超出範圍要回 `RecordError`，不可 panic

完成條件：

- [x] presence 測試：`score` 未設定、設為 0、設為 5；`bytes_out` 設為 0；`geo: {}`；`payment` 的兩個成員；`note` 設為空字串
- [x] `codes[1]`（int32 key）與 `params["utm"]` 都讀得到
- [x] 每個 root 的每個欄位都與 `test_schema()` 的定義一致
- [x] schema 不符測試：把 `user_id` 定義成 Int 來讀，得到 `RecordError`

---

## M2 語法

### T07 位置與錯誤型別　`S`

依賴：T01　｜　設計：§12.1

檔案：`src/syntax/span.rs`、`src/error.rs`

- [x] `Span`（位元組範圍）；位元組位置轉行與欄，欄以字元計
- [x] `ErrorCode`（E001–E015）、`Section`、`CompileError`、`CompileErrors`
- [x] `CompileErrors` 的 `Display`：§12.1 的格式，含原始碼片段、底線與建議

完成條件：

- [x] 多行運算式、含中文字串、錯誤在最後一個字元時，行、欄與底線位置都正確

### T08 Lexer　`M`

依賴：T07　｜　設計：§5.1

檔案：`src/syntax/lexer.rs`

- [x] §5.1 的所有詞彙
- [x] 時長：檢查單位順序、不重複、總長溢位
- [x] `$name`、`??` 產生專用 token，讓 parser 能回報 E015
- [x] 原始碼長度上限（E013）

容易出錯的地方：

- `1h30m` 是一個 token；`1e3` 是浮點；`30days` 是錯誤，不是 `30d` 加 `ays`
- `2.first` 不應被當成浮點 `2.`

完成條件：

- [x] 每類詞彙都有正反例
- [x] 未結束的字串、非法跳脫、過大整數的錯誤位置正確

### T09 AST 與 parser　`L`

依賴：T08　｜　設計：§5.2、§5.3、§13

檔案：`src/syntax/ast.rs`、`src/syntax/parser.rs`

- [x] AST 節點都帶 `NodeId`（連續編號，T14 要用來當索引）與 `Span`
- [x] 遞迴下降或 Pratt parser，優先順序依 §5.2
- [x] lambda 不做特殊處理，方法呼叫只保留參數列
- [x] 比較運算子連寫時，回報 E001 並建議改用 `&&`
- [x] 保留但未支援的語法回報 E015，附替代寫法
- [x] 深度上限（E013）：括號、一元運算子、list、呼叫、方法鏈、二元運算鏈都要計入

容易出錯的地方：

- `a + b + c + …` 會產生左傾的深樹。雖然 parser 用迴圈處理，檢查器與求值器仍會遞迴，所以深度要依**產生的樹**計算。`&&`、`||` 改用多子節點表示，長串條件才不會撞到 64 層

完成條件：

- [x] 每層優先順序與結合性都有測試
- [x] 200 個條件用 `&&` 串接可以解析；100 層括號回報 E013，不會 stack overflow
- [x] `i64` 最小值可以解析
- [x] proptest：任意字串都不 panic

---

## M3 型別檢查

### T10 函數介面與 Env　`M`

依賴：T05　｜　設計：§13、§14、§15.3

檔案：`src/functions/mod.rs`、`src/functions/registry.rs`、`src/env.rs`

- [x] `Signature`、`Function`、`Aggregate`、`CallCx`、`FunctionError`，以及 `FunctionError` 到 `RuleErrorKind` 的對應
- [x] crate 內部的 `DynAggregate` 與 blanket impl（§14.2）
- [x] registry：重名、非法名稱、不允許的型別、聚合額外參數個數相差 2，都回 `EnvError`
- [x] overload 解析：先完全相同，再轉型後相符（§14.3）
- [x] `Limits`、`Env`、`EnvBuilder`
- [x] 第一個內建函數 `now()`，用來驗證介面

完成條件：

- [x] §14 的 `Risk` 與 `Percentile` 範例可以照寫照用，放在 `tests/extension.rs`
- [x] 每種 `EnvError` 都有測試
- [x] `Aggregate::State` 不要求 `Send`（以一個測試用聚合驗證可以編譯）

### T11 IR 與純量運算式檢查　`L`

依賴：T09、T10　｜　設計：§5.3、§6.4、§7

檔案：`src/check/ir.rs`、`src/check/expr.rs`

- [x] IR：每個節點有型別、span、來源 `NodeId`；欄位以 `Arc<FieldDef>` 引用；區域變數以編號引用
- [x] 名稱解析：`last`、`prev`、`records`、`msg`、emit 名稱、lambda 參數
- [x] 欄位存取，含巢狀 message；未知欄位給建議
- [x] 所有運算子的型別規則；在需要處插入明確的轉 float 節點
- [x] 整數常數依對面型別調整；list 常數的元素型別推導
- [x] enum 與字串常數比較：編譯期換成編號
- [x] 函數呼叫與方法寫法；呼叫 `specialize`，錯誤轉成 E008
- [x] 錯誤後繼續：出錯的節點標為未知型別，後續不再重複報錯

完成條件：

- [x] 一個運算式內兩個獨立錯誤會一起回報，且沒有衍生錯誤
- [x] `last.type == "EXPROT"` 是 E005，建議 `EXPORT`
- [x] `last.bytes_out + 1` 是 uint；`last.bytes_out - 1` 是 int；`last.bytes_out + 1.5` 是 float
- [x] `last.user_id.lower()` 與 `lower(last.user_id)` 產生相同的 IR（內建函數到 M5 才有，這裡由測試自行註冊 `lower`）

### T12 集合、lambda 與特殊形式檢查　`M`

依賴：T11　｜　設計：§5.3、§6.3、§8、§9.4

檔案：`src/check/collection.rs`

- [x] §8 的所有方法，依參數個數分辨直接形式與 lambda 形式
- [x] lambda 參數：必須是識別字、不可是保留字、不可遮蔽（E009）；支援巢狀
- [x] 自訂聚合的檢查，走同一套規則
- [x] `Record` 與 `Message` 的區別：`filter`、`first`、`last`、`[i]` 保留 `Record`
- [x] `xs[i]`、`m[k]`、`in`、`has()`、`length()`
- [x] 轉型函數 `int`、`float`、`string`、`bool` 的檢查，包含接受 enum

完成條件：

- [x] 內層 lambda 能用外層參數；同名回報 E009
- [x] `has(1 + 1)`、`xs[-1]`、對 string 呼叫 `sum` 都得到正確代碼
- [x] `records.map(r, r.geo).first()` 的型別是 Message，不是 Record

### T13 規則層級檢查　`M`

依賴：T12　｜　設計：§4、§11、§12.1

檔案：`src/rule.rs`、`src/check/rule.rs`

- [x] `Rule`、`OneOrMany` 與 serde，未知欄位要報錯
- [x] 各段落可用的名稱與結果型別（§4 表格），違反為 E014
- [x] `emit` 依相依關係排序，循環為 E010 並列出循環路徑
- [x] `emit` 名稱檢查；enum 結果記下所屬 enum，輸出時才轉成名稱，其他 emit 引用時仍是 enum
- [x] id 空白或重複（E012）、未登記的型別（E011）
- [x] 這一步先只支援有寫 `message` 的規則：每個型別各編譯一份

完成條件：

- [x] §4 的完整範例能由 JSON 載入並編譯
- [x] `emit` 書寫順序顛倒仍可編譯；`a: b`、`b: a` 為 E010
- [x] 一份規則集有三條壞規則時，一次回報全部錯誤

### T14 沒寫 `message` 的規則　`M`

依賴：T13　｜　設計：§10

檔案：`src/check/infer.rs`

- [x] 第一輪：對每個 root type 走訪，記錄 `observed[NodeId]`，此輪的錯誤都丟棄
- [x] 第二輪：缺欄位時依 §10 的表格處理
- [x] 每個 `(規則, 型別)` 的缺欄位清單，之後放進 `RuleReport`
- [x] 同名但型別不同造成的型別錯誤，訊息要指出 message type

容易出錯的地方：

- 欄位缺在巢狀路徑中間時，上層會先得到預設的空 message，下層欄位再照該 message 的定義檢查
- 有寫 `message` 的規則不可套用這個機制

完成條件：以 `AuditEvent`、`Order`、`Ping` 三個 root 測試

- [x] `last.country == "TW"`：只有 Order 有此欄位，其餘讀到空字串
- [x] `last.contry == "TW"`：E003，建議 `country`
- [x] `last.score == 1 || last.amount > 5`：沒有任何型別同時擁有兩個欄位，仍可編譯
- [x] `last.items.any(i, i.sku == "A")`：AuditEvent 與 Ping 走訪空集合
- [x] `last.geo.country == "TW"`：Ping 沒有 `geo`，得到空 message 再讀到空字串
- [x] 另建兩個 root，同名欄位分別是 string 與 int，第三個 root 缺該欄位：E004

---

## M4 求值

### T15 純量求值　`L`

依賴：T11　｜　設計：§7、§12.2、§13

檔案：`src/eval/mod.rs`、`src/eval/ops.rs`

- [x] 遞迴走訪 IR；追蹤器以泛型參數傳入，先提供空實作（T24 才實作內容）
- [x] 求值環境：batch、group、區域變數、`now`、時區、剩餘步數
- [x] §7.1 的算術與錯誤；§7.2 的精確混合比較
- [x] 短路
- [x] 步數與字串長度上限
- [x] 錯誤帶 span，之後轉成行與欄
- [x] `int`、`float`、`string`、`bool`、`length` 的求值

容易出錯的地方：

- int 與 float 比較不可以直接轉 f64。先處理 NaN 與超出 i64 範圍的情況，再比整數部分與小數部分
- `i64::MIN % -1` 在 Rust 會溢位，數學結果是 0

完成條件：

- [x] `9007199254740993 > 9007199254740992.0` 為 true；`-1 < 18446744073709551615` 為 true
- [x] `false && 1 / 0 > 0` 為 false；`1 / 0 > 0 || true` 是 DivisionByZero
- [x] proptest：int、uint、float 兩兩比較與精確參考實作一致

### T16 集合求值　`L`

依賴：T12、T15　｜　設計：§8、§14.2

檔案：`src/eval/collection.rs`

- [x] §8 的所有方法，含空集合結果
- [x] `any`、`all` 提早結束
- [x] 整數 `sum` 用 i128 累加，最後檢查範圍
- [x] `unique`、`top` 使用 `Key`，順序依 §8
- [x] 自訂聚合經由 `DynAggregate::run`
- [x] 每走訪一個元素扣一步

完成條件：

- [x] §8 表格每一列都有一般與空集合測試
- [x] `[i64::MAX, 1, -1].sum()` 不是錯誤
- [x] 1,000 筆的雙層 `any` 會觸發 StepLimit，不會長時間執行

### T17 規則求值流程　`M`

依賴：T13、T14、T16　｜　設計：§11

檔案：`src/eval/rule.rs`

- [x] 對單一規則與單一型別執行 §11 第 4 步
- [x] group 延後建立，同一條規則內只建一次
- [x] `emit` 依相依順序求值；已算出的值可被引用，不重算
- [x] `evidence` 轉成遞增且不重複的索引，略過沒有索引的 record
- [x] `RuleError.matched` 正確反映錯誤階段

完成條件：

- [x] §4 的範例規則從 JSON 載入，對一批混合 user 的 record 得到正確的 key、emit 與 evidence
- [x] batch 只有一筆時：`prev` 為空、`records` 有一筆
- [x] 只用 `last` 的規則，即使其他 record 的 `group_by` 會出錯，仍正常命中
- [x] `when` 成立但 `emit` 除以零：沒有 Hit，有一筆 `matched = true` 的錯誤

試寫後補上（設計：§4、§8）：

- [x] `let` 段：相依排序、型別檢查、用到時才求值並記住結果
- [x] 常數定義等同直接寫在使用處；`emit` 可以直接輸出同名定義
- [x] `let` 的錯誤指向定義本身；引用鏈的深度算進上限（E013）
- [x] 相依排序不用遞迴，很長的引用鏈不會 stack overflow
- [x] `tail(n)`

> 這是第一個完整的端到端里程碑。先停下來用幾條真實規則試寫，確認語法順手，再繼續往下做。
>
> 修改 `tests/fixtures/rules.json` 與 `batches.json`，再執行 `cargo test --test engine fixture_rules -- --nocapture`，就會印出每批資料的結果。

---

## M5 內建函數

每個任務都用 T10 的公開 trait 實作（§14.1 列出的例外由檢查器與求值器直接處理，已在 T12、T15 完成），並為每個函數加上一般、邊界與錯誤案例。公開的 Engine API 到 T22 才有，所以這些案例先放在 `src/functions/tests.rs`；T25 再補外部的 `tests/semantics.rs`。

共用部分在 `src/functions/builtin.rs`：以 closure 定義函數，需要常數參數的函數在 `specialize` 時才產生計算方式。

### T18 字串函數　`M`

依賴：T17　｜　設計：§9.1

檔案：`src/functions/string.rs`

- [x] §9.1 全部函數（`length` 已在 T15 完成）
- [x] 移除 `src/functions/testing.rs` 的 `Lower`，改用內建的 `lower`
- [x] `matches` 以 `specialize` 預先編譯，設定 1 MiB 大小上限；pattern 不是常數為 E008

完成條件：

- [x] `substring` 的負索引、超出範圍、多位元組字元
- [x] 壞的 regex 在編譯規則時就回報，錯誤位置指到該參數

### T19 日期時間函數　`M`

依賴：T17　｜　設計：§7.3、§9.2

檔案：`src/functions/time.rs`

- [x] §9.2 全部函數；時區參數為常數時在編譯期檢查，否則執行期檢查
- [x] unit 與格式必須是常數，在 `specialize` 檢查並轉成內部表示
- [x] `date_diff`：day 以上依日曆，hour 以下依實際時間

jiff 1.1 的名稱：`Timestamp::to_zoned_datetime(tz)`、`ZonedDateTime::start_of_day()`、`Weekday::to_monday_one_offset()`、`jiff::fmt::strtime::format`。

完成條件：

- [x] `date(timestamp("2026-01-14T23:59:00Z"))` 在 `Asia/Taipei` 是 `2026-01-14T16:00:00Z`
- [x] 紐約 2026-03-09 當天起點：減 `7d` 落在 `23:00`，`date_add(…, -7, "day")` 落在 `00:00`
- [x] 紐約 2026-03-08 到 03-09 的當天起點相差 1 天（實際只有 23 小時）
- [x] `weekday` 的週一是 1、週日是 7

### T20 數學與轉型函數　`S`

依賴：T17　｜　設計：§9.4

檔案：`src/functions/math.rs`

- [x] §9.4 的數學函數與 NonFinite 錯誤（轉型函數已在 T15 完成）

完成條件：

- [x] `round(2.5)` 是 3、`round(-2.5)` 是 -3、`round(1.005, 2)` 是 1.0
- [x] `int("abc")`、`int(1e300)`、`sqrt(-1)`、`log(0)` 的錯誤種類正確
- [x] `string(last.type)` 對未知編號得到數字字串

### T21 bucket　`S`

依賴：T17　｜　設計：§9.3

檔案：`src/functions/stats.rs`

- [x] 邊界與標籤都必須是常數，在 `specialize` 檢查遞增與個數
- [x] 移除 `src/functions/testing.rs` 的 `Bucket`，改用內建的 `bucket`

完成條件：

- [x] 邊界值落在右側區間
- [x] 邊界未遞增、標籤個數不符、非常數參數，都是 E008

---

## M6 引擎

### T22 RuleSet 與 Engine　`M`

依賴：T17（建議在 T18–T21 之後）　｜　設計：§11、§15.3

檔案：`src/engine.rs`、`tests/engine.rs`

- [x] `Env::compile`、`RuleSet`（依型別分組、保留規則順序）、`EvalOptions`
- [x] batch 檢查與三種 `EvalError`
- [x] 移除 `src/lib.rs` 暫時的 `#![allow(dead_code)]`
- [x] `Engine::new`、`eval`、`snapshot`
- [x] `RuleSet::decode`（feature `prost-reflect`）
- [x] `EvalResult`、`Hit`、`RuleError` 的 serde 輸出

完成條件：

- [x] 同一個 Engine 處理 `AuditEvent` 與 `Order`，只跑各自適用的規則
- [x] 一條規則出錯，不影響其他規則的結果
- [x] 注入固定的 `now` 後，重複求值得到完全相同的 JSON
- [x] `Engine`、`Env`、`RuleSet` 是 `Send + Sync`（以編譯期斷言測試）

### T23 Hot reload　`M`

依賴：T22　｜　設計：§15.4

檔案：`src/engine.rs`、`tests/reload.rs`

- [x] `reload`、`reload_with`，以 `Mutex` 序列化、`ArcSwap` 切換
- [x] `ReloadReport`，含每條規則適用的型別與缺欄位
- [x] 失敗時快照與版本都不變

完成條件：

- [x] 壞規則讓 reload 失敗後，`eval` 仍使用舊規則與舊版本號
- [x] 換上多一個欄位的 schema 後，使用新欄位的規則可以生效
- [x] 欄位型別改變後，送入舊 schema 解碼的 message：用到該欄位的規則回 Record 錯誤，其他規則正常
- [x] 並行測試：多執行緒持續 `eval`，同時反覆 reload 兩份結果不同的規則，每個結果的內容都與它的 `version` 相符

### T24 Explain　`M`

依賴：T22　｜　設計：§16

檔案：`src/eval/explain.rs`

- [x] 實作 T15 預留的追蹤器，建立 `ExplainNode` 樹
- [x] 短路的部分標為 Skipped；錯誤標在出錯的節點
- [x] 用到的 `let` 各自一個段落，引用處只顯示值
- [x] lambda 明細上限 10 個元素，其餘計數
- [x] `Explanation` 的 `Display` 與 serde
- [x] 未知規則 id 回 `UnknownRule`；規則存在但不適用該型別時，結果為 Miss，`sections` 為空

完成條件：

- [x] §16 的範例輸出有快照測試；測試直接比對設計文件的內容，兩邊不會不一致
- [x] proptest：`explain` 的結論與 `eval` 相同

---

## M7 驗證與交付

### T25 語意與錯誤代碼完整性　`M`

依賴：T24　｜　設計：§6–§9、§12、§17

- [x] 逐條對照 §6–§9，補齊 `tests/semantics.rs` 缺少的案例
- [x] `tests/compile_errors.rs`：E001–E015 每個至少一例，檢查代碼、行欄與建議
- [x] 附錄 A 對照表：每一列都有可編譯的範例

完成條件：

- [x] 有測試會列舉所有 `ErrorCode`，少一個案例就失敗
- [x] 有測試會列舉所有內建函數名稱，沒有語意測試的函數會失敗

### T26 屬性測試　`M`

依賴：T25　｜　設計：§17

- [x] 依型別產生合法運算式，任意資料求值都不 panic
- [x] prost 後端與 `TestRecord` 對相同資料得到相同結果
- [x] group 不變量：`records` 等於 `prev` 加 `last`；`evidence` 遞增、不重複且都在 group 內

完成條件：

- [x] 一般測試使用預設案例數；另以 `PROPTEST_CASES=10000` 跑過一次並修完發現的問題

### T27 Benchmark　`S`

依賴：T24　｜　設計：§17、§18.2

檔案：`benches/eval.rs`

- [x] 300 條規則：60% 只看 `last`、30% 有 `prev` 聚合、10% 有 `group_by` 與 regex
- [x] batch 大小 1、10、100、1000；分開量測解碼、求值、編譯規則集

完成條件：

- [x] 結果寫入 `docs/BENCHMARK.md`，註明機器與 Rust 版本，並指出最花時間的部分，作為 §18.2 排序依據

### T28 使用者文件與範例　`M`

依賴：T24

- [x] `README.md`：用途、五分鐘上手、一條完整規則
- [x] `docs/LANGUAGE.md`：給規則作者看的語言手冊，包含 §6.3 的預設值陷阱、空集合的 `all`、日光節約時間
- [x] `docs/MIGRATION.md`：由附錄 A 擴寫
- [x] `examples/quickstart.rs`、`examples/custom_function.rs`、`examples/hot_reload.rs`
- [x] 所有公開項目都有 rustdoc，主要型別附範例

完成條件：

- [x] 三個 example 都能執行
- [x] `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features` 通過
- [x] README 的程式碼會被 doctest 執行

### T29 交付檢查　`S`

依賴：T25–T28

- [x] 檢查公開 API：不該公開的型別已隱藏，會擴充的 enum 與 struct 有 `#[non_exhaustive]`
- [x] `CHANGELOG.md`
- [x] 逐條確認 DESIGN.md 與實作一致，把狀態改為已實作

完成條件：

- [x] 共同檢查通過
- [x] Rust 1.101.0（最低版本）的 `cargo check --lib --all-features` 通過
- [x] `cargo package --list` 只包含必要檔案

---

## 設計章節對照

| 設計章節 | 任務 |
|---|---|
| §3 架構 | T01 |
| §4 規則格式 | T13 |
| §5 語法 | T08、T09 |
| §6 型別系統 | T03、T04、T06、T11 |
| §7 運算語意 | T11、T15、T19 |
| §8 集合運算 | T12、T16 |
| §9 內建函數 | T18、T19、T20、T21 |
| §10 規則與型別的對應 | T14 |
| §11 求值流程 | T17、T22 |
| §12 錯誤模型 | T07、T15、T25 |
| §13 資源上限 | T08、T09、T10、T15 |
| §14 函數擴充 | T10、T16 |
| §15 公開 API | T04、T05、T06、T22、T23 |
| §16 Explain | T24 |
| §17 測試策略 | T02、T25、T26、T27 |
| §18 後續版本 | 待辦，見下 |

## 第一版之後

依 §18，尚未排序：

- [ ] 外傳變數與求值時運算式（§18.1）
- [ ] 讀欄位只查一次、共用分組、共用子運算式、`last` 等值索引、原始 bytes 後端（§18.2，依 [BENCHMARK.md](BENCHMARK.md) 排序）
- [ ] 檢查規則的 CLI、原生 prost struct 後端、Decimal（§18.3）
