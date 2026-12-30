# 規則語言手冊

給寫規則的人看，不需要懂 Rust。把 protorule 接進程式的方法見 [README](../README.md)；從 filter-dsl 轉過來的話，先看 [MIGRATION.md](MIGRATION.md)。

運算式後面的 `//` 註解是它的結果，以 JSON 表示。這些範例都由測試執行過，用的是 [§2](#2-範例資料) 的資料。

- [1. 一條規則](#1-一條規則)
- [2. 範例資料](#2-範例資料)
- [3. `last`、`prev`、`records` 與分組](#3-lastprevrecords-與分組)
- [4. 寫運算式](#4-寫運算式)
- [5. 沒有值的時候](#5-沒有值的時候)（最容易出錯，請務必看過）
- [6. 數值](#6-數值)
- [7. 集合](#7-集合)
- [8. 時間](#8-時間)
- [9. 其他函數](#9-其他函數)
- [10. 一條規則用在多種型別](#10-一條規則用在多種型別)
- [11. 錯誤](#11-錯誤)
- [12. 常見寫法](#12-常見寫法)
- [13. 寫在 YAML 裡](#13-寫在-yaml-裡)

## 1. 一條規則

引擎每次收到**一批**同型別的 message，依先後排列，最後一筆是觸發這次比對的事件。規則描述什麼情況算命中，以及命中時要輸出什麼。

```yaml
id: export-after-fails
description: 多次登入失敗後匯出資料
tags: [security]
message: acme.AuditEvent
group_by: msg.user_id
let:
  fails: prev.filter(p, p.type == "LOGIN_FAIL")
when: last.type == "EXPORT" && fails.count() >= 2
emit:
  fail_count: fails.count()
  level: bucket(fail_count, [5, 10], ["low", "mid", "high"])
evidence: fails
```

以 §2 的資料執行，結果是：

```json
{
  "rule_id": "export-after-fails",
  "tags": ["security"],
  "key": ["amy"],
  "emit": { "fail_count": 2, "level": "low" },
  "evidence": [0, 2]
}
```

| 段落 | 必填 | 內容 |
|---|---|---|
| `id` | 是 | 同一份規則裡不能重複 |
| `description`、`tags` | | 給人看的說明；`tags` 會原樣帶到結果 |
| `message` | | 適用的 message type，一個或多個。沒寫就套用到所有登記的型別，見 [§10](#10-一條規則用在多種型別) |
| `group_by` | | 分組的 key，一個或多個，見 [§3](#3-lastprevrecords-與分組) |
| `let` | | 取名字的中間結果，可以在 `when`、`emit`、`evidence` 和其他 `let` 裡使用 |
| `when` | 是 | 命中條件，結果必須是 true 或 false |
| `emit` | | 命中時要算的值，結果是純量或純量的 list |
| `evidence` | | 命中時要回報哪幾筆，預設是最後一筆。結果裡是它們在這批資料中的位置，從 0 開始 |

`let` 與 `emit` 的細節：

- 不看書寫順序，可以引用寫在後面的名稱，但不能繞成一圈。
- `emit` 的項目可以引用其他 `emit` 項目（上例的 `level` 用了 `fail_count`）；`when` 不能引用 `emit`，要共用請放在 `let`。
- `let` 用到時才計算，而且只算一次。上例的 `last.type == "EXPORT"` 不成立時，不會去算 `fails`。
- `emit` 和 `let` 可以同名，但內容要一樣：`fails: fails` 是把同名的 `let` 直接輸出。

## 2. 範例資料

本手冊使用這個 message type：

```proto
enum EventType {
  EVENT_TYPE_UNSPECIFIED = 0;
  LOGIN_OK = 1;
  LOGIN_FAIL = 2;
  EXPORT = 3;
}

message AuditEvent {
  string company_id = 1;
  string user_id = 2;
  EventType type = 3;
  google.protobuf.Timestamp ts = 4;
  Geo geo = 5;                          // Geo 有 country 與 city
  map<string, string> params = 6;
  optional int32 score = 7;
  uint64 bytes_out = 8;
  google.protobuf.Duration elapsed = 9;
  google.protobuf.StringValue note = 10;
  map<int32, string> codes = 11;
}
```

以及這五筆資料，`last` 是最後一筆。`now()` 是 `2026-03-01T12:00:00Z`（星期日），時區是 UTC。

```json
[
  {"user_id": "amy", "type": "LOGIN_FAIL", "ts": "2026-03-01T10:40:00Z", "geo": {"country": "TW"}},
  {"user_id": "bob", "type": "LOGIN_OK", "ts": "2026-03-01T11:10:00Z", "geo": {"country": "JP"}, "score": 0},
  {"user_id": "amy", "type": "LOGIN_FAIL", "ts": "2026-03-01T11:20:00Z", "geo": {"country": "TW"}},
  {"user_id": "amy", "type": "LOGIN_OK", "ts": "2026-03-01T11:45:00Z", "geo": {"country": "US"}, "score": 35},
  {"user_id": "amy", "type": "EXPORT", "ts": "2026-03-01T11:50:00Z", "score": 80, "bytes_out": "52400000",
   "elapsed": "95s", "note": "Weekly report", "params": {"os": "mac", "retries": "12"}}
]
```

欄位一律用 proto 裡的原名（`user_id`），不接受 JSON 名稱（`userId`）。

## 3. `last`、`prev`、`records` 與分組

| 名稱 | 內容 |
|---|---|
| `last` | 最後一筆 |
| `prev` | 最後一筆以外的，依先後排列 |
| `records` | 全部，也就是 `prev` 加上 `last` |
| `msg` | 只能用在 `group_by`，代表每一筆 |

```js
last.user_id                              // "amy"
prev.count()                              // 4
records.map(r, r.user_id)                 // ["amy", "bob", "amy", "amy", "amy"]
prev.last().type                          // "LOGIN_OK"，前一筆
records[0].type                           // "LOGIN_FAIL"，索引從 0 開始
```

寫了 `group_by` 之後，`prev` 與 `records` 只包含和 `last` 同組的資料。**每次只看 `last` 所在的那一組**，其他組不會被檢查，所以一條規則每次最多命中一次。

```yaml
id: users-own-events
message: acme.AuditEvent
group_by: [msg.company_id, msg.user_id]
when: records.count() >= 4
emit:
  countries: records.unique(r, r.geo.country)
```

```json
{
  "rule_id": "users-own-events",
  "tags": [],
  "key": ["", "amy"],
  "emit": { "countries": ["TW", "US", ""] },
  "evidence": [4]
}
```

這個結果有兩個空字串：`company_id` 都沒設定，最後一筆也沒有 `geo`。原因見 [§5](#5-沒有值的時候)。

## 4. 寫運算式

### 常數

```js
42                                        // 42
1_000_000                                 // 1000000
1.5e3                                     // 1500.0
"雙引號"                                  // "雙引號"
'單引號也可以'                            // "單引號也可以"
"跳脫 \"引號\" 與換行 \n"                 // "跳脫 \"引號\" 與換行 \n"
r"\d+"                                    // "\\d+"，r 開頭不處理跳脫，適合 regex
[1, 2, 3]                                 // [1, 2, 3]
1h30m                                     // "PT1H30M"，時長
```

時長的單位是 `ms`、`s`、`m`、`h`、`d`、`w`，由大到小寫。`d` 固定是 24 小時。

### 運算子

由低到高：

| 優先順序 | 運算子 | 說明 |
|---|---|---|
| 1 | `條件 ? 甲 : 乙` | 條件成立時是甲，否則是乙 |
| 2 | `\|\|` | 或 |
| 3 | `&&` | 且，比 `\|\|` 優先 |
| 4 | `==` `!=` `<` `<=` `>` `>=` `in` | 不能連著寫，`1 < x < 5` 要寫成 `x > 1 && x < 5` |
| 5 | `+` `-` | 也用在字串串接與時間加減 |
| 6 | `*` `/` `%` | |
| 7 | `!` `-` | 相反、負號 |

```js
last.score > 50 && last.user_id == "amy"  // true
last.score > 90 ? "high" : "normal"       // "normal"
last.user_id in ["amy", "bob"]            // true
"os" in last.params                       // true，map 是檢查有沒有這個 key
!(last.user_id == "bob")                  // true
"user:" + last.user_id                    // "user:amy"
```

`&&`、`||`、`? :` 只計算需要的部分，沒算到的不會出錯：

```js
prev.count() == 0 || 10 / prev.count() > 2   // true，prev 是空的時候不會除以 0
```

### 欄位、list 與 map

```js
last.geo.country                          // ""，一路點下去，中間沒設定也不會出錯
last.params["os"]                         // "mac"
records.map(r, r.score)[3]                // 35
```

### enum

enum 直接和名稱比較。名稱寫錯會在載入規則時被抓到。

```js
last.type == "EXPORT"                     // true
last.type in ["LOGIN_OK", "LOGIN_FAIL"]   // false
last.type == "EXPROT"                     // E005
string(last.type).starts_with("EXP")      // true，要當字串處理時先轉換
int(last.type)                            // 3
```

### 函數

函數有兩種寫法，意思相同：

```js
upper(last.user_id)                       // "AMY"
last.user_id.upper()                      // "AMY"
```

[§7](#7-集合) 的集合方法只有第二種寫法。

## 5. 沒有值的時候

語言裡沒有 null。讀到沒有值的地方，一律得到**該型別的預設值**：

| 型別 | 預設值 |
|---|---|
| bool | `false` |
| 數值 | `0` |
| string、bytes、list、map | 空的 |
| timestamp | `1970-01-01T00:00:00Z` |
| duration | `0s` |
| enum | 第一個成員，例如 `EVENT_TYPE_UNSPECIFIED` |

欄位沒設定、外層的 message 沒設定、map 沒有那個 key、索引超出範圍、對空的集合取 `first()`，都算沒有值。

```js
last.geo.city                             // ""
last.params["browser"]                    // ""
records[99].user_id                       // ""
prev.first().score                        // 0
```

好處是不必處處檢查，代價是有三個陷阱。

### 陷阱一：小於、等於預設值的比較會命中沒設定的資料

第一筆與第三筆沒有 `score`，仍然符合 `score < 10`：

```js
prev.count(p, p.score < 10)                     // 3
prev.count(p, has(p.score) && p.score < 10)     // 1
```

`has(...)` 檢查有沒有值。條件包含預設值（`< 10`、`== ""`、`!= "US"`、`== false`）時，先想一想沒設定的資料該不該算，不該算就加上 `has`。

### 陷阱二：沒有 key 的資料會被分到同一組

`group_by: msg.user_id` 會把所有沒有 `user_id` 的資料當成同一個人。不希望如此時，在 `when` 加上 `last.user_id != ""`。

### 陷阱三：`has` 對一般的 proto3 欄位分不出「沒設定」與「設成 0」

proto3 的純量欄位沒有記錄有沒有設定過，`has` 只能檢查它是不是預設值。

| 欄位 | `has` 為 true 的條件 |
|---|---|
| `optional`、`oneof`、message、`google.protobuf.*Value`、proto2 欄位 | 有設定，即使設成 0 或空字串 |
| 其他純量欄位 | 不等於預設值 |
| list、map | 不是空的 |
| `xs[i]`、`m["key"]` | 索引在範圍內、有這個 key |

```js
has(records[1].score)                     // true，optional 欄位設成 0 也算有設定
has(records[1].bytes_out)                 // false，一般欄位的 0 等於沒設定
has(last.geo)                             // false
has(last.params["os"])                    // true
```

需要分辨 0 與沒設定時，請在 proto 把欄位改成 `optional`。

## 6. 數值

有三種：int（有號整數）、uint（無號整數）、float（浮點數）。proto 的 `uint32`、`uint64` 是 uint，其他整數型別是 int。

```js
7 / 2                                     // 3.5，除法一律得到 float
int(7 / 2)                                // 3，int() 捨去小數
7 % 2                                     // 1
last.score * 1.5                          // 120.0
last.score == 80.0                        // true，不同數值型別可以直接比較
last.bytes_out > last.score               // true
```

算不出結果時，這條規則會回報錯誤，而不是得到奇怪的值：

```js
1 / 0                                     // 錯誤 division_by_zero
9223372036854775807 + 1                   // 錯誤 overflow
sqrt(-1)                                  // 錯誤 non_finite
```

分母可能是 0 時先檢查。`prev` 是空的時候 `avg` 是 0，所以算比例的規則常需要這種寫法：

```js
prev.sum(p, p.bytes_out) > 0 ? last.bytes_out / prev.avg(p, p.bytes_out) : 0   // 0.0
```

## 7. 集合

`prev`、`records`、repeated 欄位，以及傳回 list 的運算都可以用這些方法。需要逐筆計算時，第一個參數是自己取的名稱，代表目前這一筆：

```js
prev.count(p, p.type == "LOGIN_FAIL")     // 2
```

| 方法 | 結果 | 空集合 |
|---|---|---|
| `count()`、`count(x, 條件)` | 個數 | 0 |
| `any(x, 條件)` | 有任何一筆符合 | false |
| `all(x, 條件)` | 每一筆都符合 | **true** |
| `filter(x, 條件)` | 只留下符合的 | 空 |
| `map(x, 運算式)` | 每一筆換成運算式的結果 | 空 |
| `first()`、`last()` | 第一筆、最後一筆 | 預設值 |
| `tail(n)` | 最後 n 筆，不足 n 筆時是全部 | 空 |
| `sum()`、`sum(x, 值)` | 總和 | 0 |
| `avg()`、`avg(x, 值)` | 平均 | 0 |
| `min()`、`min(x, 值)`、`max()`、`max(x, 值)` | 最小、最大 | 預設值 |
| `unique()`、`unique(x, 值)` | 不重複的值，依第一次出現的順序 | 空 |
| `top(n)`、`top(x, 值, n)` | 出現最多次的 n 個值；一律是 list | 空 |
| `busiest(時長)`、`busiest(x, 時間, 時長)` | 任一段這麼長的時間內，筆數最多的那些，見[下面](#最密集的一段時間) | 空 |

```js
records.any(r, r.geo.country == "JP")                          // true
records.all(r, r.user_id != "")                                // true
prev.filter(p, p.user_id == "amy").map(p, p.score)             // [0, 0, 35]
prev.first().user_id                                           // "amy"
prev.last().user_id                                            // "amy"
records.tail(2).map(r, r.type)                                 // ["LOGIN_OK", "EXPORT"]
records.sum(r, r.score)                                        // 115
records.avg(r, r.score)                                        // 23.0
prev.min(p, p.ts)                                              // "2026-03-01T10:40:00Z"
prev.max(p, p.score)                                           // 35
records.map(r, r.score).max()                                  // 80，list 裡已經是值，不必再寫 x
records.unique(r, r.user_id)                                   // ["amy", "bob"]
records.top(r, r.user_id, 1)                                   // ["amy"]
records.top(r, r.user_id, 1).first()                           // "amy"
```

### 陷阱：空集合的 `all` 是 true

沒有任何一筆不符合，所以是 true。想表達「有資料，而且全部符合」時要一起檢查個數：

```js
prev.filter(p, p.user_id == "eve").all(p, p.type == "LOGIN_OK")   // true，其實沒有 eve
```

「最後三筆都失敗」也一樣，資料只有一筆時 `tail(3)` 只有一筆：

```yaml
id: three-fails-in-a-row
message: acme.AuditEvent
group_by: msg.user_id
let:
  last_three: records.tail(3)
when: last_three.count() == 3 && last_three.all(r, r.type == "LOGIN_FAIL")
evidence: last_three
```

### 最密集的一段時間

`busiest(x, 時間, 時長)` 找出筆數最多的一段時間，傳回那段時間內的每一筆。後面接 `count()` 就是「任一小時內最多幾次」：

```js
records.busiest(r, r.ts, 1h).count()                           // 4
records.busiest(r, r.ts, 10m).map(r, r.type)                   // ["LOGIN_OK", "LOGIN_FAIL"]
records.busiest(r, r.ts, 1h).unique(r, r.user_id)              // ["bob", "amy"]
records.map(r, r.ts).busiest(5m)                               // ["2026-03-01T11:45:00Z", "2026-03-01T11:50:00Z"]
```

- 時段可以從任何時間開始，不必是整點；剛好相差一小時也算在 `1h` 內。
- 有好幾段一樣多時，取最早的一段。第二行的 11:10 與 11:20 是一段，11:45 與 11:50 也是一段，所以得到前者。
- 比的是筆數。`unique` 接在後面，算的是那段時間裡有幾個不重複的值。
- 沒有時間的資料會被當成同一個時間（1970 年），可能反而變成最密集的一段。時間可能沒設定時，先用 `filter(r, has(r.ts))` 排除。

### 內層的集合

逐筆計算時可以再用集合方法，但名稱不能和外層相同：

```js
records.filter(r, prev.count(p, p.user_id == r.user_id) > 1).count()   // 4
```

`evidence` 只接受這批資料裡的紀錄，例如 `last`、`records`、`prev.filter(...)`、`records.tail(3)`、`prev[0]`。

## 8. 時間

```js
now()                                     // "2026-03-01T12:00:00Z"
last.ts >= now() - 30m                    // true
last.ts - records[0].ts                   // "PT1H10M"，時間相減是時長
last.elapsed > 1m                         // true
```

`now()` 在一次比對裡固定不變。用過去的資料重跑時，由呼叫的程式指定 `now()`，否則時間條件會以重跑當下計算。

時間條件只寫下限時，不會排除時間晚於 `now()` 的資料。上游的時鐘可能不準時，再加上 `p.ts <= now()`。

### 日期與時區

取日期、星期、小時都和時區有關。沒寫時區時，用呼叫的程式指定的時區（預設 UTC）；最後多寫一個參數可以指定時區。

```js
date(now())                               // "2026-03-01T00:00:00Z"，當天的起點
date(now(), "Asia/Taipei")                // "2026-02-28T16:00:00Z"，台北 3 月 1 日的起點
hour(last.ts)                             // 11
hour(last.ts, "Asia/Taipei")              // 19
weekday(now())                            // 7，1 是星期一，7 是星期日
year(now())                               // 2026
month(now())                              // 3
day(now())                                // 1
format(last.ts, "%Y-%m-%d %H:%M", "Asia/Taipei")       // "2026-03-01 19:50"
records.count(r, r.ts >= date(now()))                  // 5，今天的筆數
records.unique(r, date(r.ts)).count()                  // 1，有幾天有資料
```

### 日曆加減與日光節約時間

`7d` 是固定的 168 小時。有日光節約時間的地區，一天可能是 23 或 25 小時，用時長加減會差一小時。要依日曆計算，請用 `date_add`。

紐約在 2026 年 3 月 8 日開始日光節約時間，那天只有 23 小時：

```js
date_add(timestamp("2026-03-08T00:00:00-05:00"), 1, "day", "America/New_York")   // "2026-03-09T04:00:00Z"，隔天的午夜
timestamp("2026-03-08T00:00:00-05:00") + 1d                                      // "2026-03-09T05:00:00Z"，隔天的凌晨一點
```

UTC 和台北沒有日光節約時間，兩種寫法結果相同。

```js
date_add(date(now()), -1, "month")                                     // "2026-02-01T00:00:00Z"
date_add(timestamp("2026-01-31T00:00:00Z"), 1, "month")                // "2026-02-28T00:00:00Z"，沒有那一天時取月底
date_diff(now(), timestamp("2026-02-20T18:00:00Z"), "day")             // 8，滿 8 天，不足一天的捨去
date_diff(date(now()), date(timestamp("2026-02-20T18:00:00Z")), "day") // 9，跨了 9 個日期
```

`date_add` 與 `date_diff` 的單位可以是 `"second"`、`"minute"`、`"hour"`、`"day"`、`"week"`、`"month"`、`"year"`。`date_diff(a, b, 單位)` 是 a 減 b。

### 轉換

```js
timestamp("2026-03-01T08:00:00+08:00")    // "2026-03-01T00:00:00Z"
from_seconds(1772366400)                  // "2026-03-01T12:00:00Z"
from_millis(1772366400000)                // "2026-03-01T12:00:00Z"
to_millis(now())                          // 1772366400000
total_seconds(last.elapsed)               // 95.0
```

`format` 的格式是 strftime：`%Y` 年、`%m` 月、`%d` 日、`%H` 時、`%M` 分、`%S` 秒、`%A` 星期。

## 9. 其他函數

### 字串

```js
contains(last.note, "report")             // true
starts_with(last.note, "Weekly")          // true
ends_with(last.note, "report")            // true
lower(last.note)                          // "weekly report"
upper(last.params["os"])                  // "MAC"
trim("  a  ")                             // "a"
replace("a-b-c", "-", "")                 // "abc"
split("a,b,,c", ",")                      // ["a", "b", "", "c"]
split("tw,jp", ",")[1]                    // "jp"
substring("protobuf", 0, 5)               // "proto"，從第 0 個字開始取 5 個
substring("protobuf", -3)                 // "buf"，負數從尾端算
concat("a", "-", "b")                     // "a-b"
length("規則")                            // 2，以字計算；也可以用在 list 與 map
matches(last.note, "rep.*t")              // true
matches(last.note, r"^\w+$")              // false
```

`matches` 是**搜尋**，字串裡有一段符合就算。要整串符合，請用 `^` 和 `$` 包起來。大小寫有別，不分大小寫請在開頭加 `(?i)`：

```js
matches(last.note, "(?i)^weekly")         // true
```

### 數學

```js
abs(-5)                                   // 5
round(3.14159, 2)                         // 3.14
round(2.5)                                // 3.0
ceil(1.2)                                 // 2.0
floor(1.8)                                // 1.0
pow(2, 10)                                // 1024.0
sqrt(16)                                  // 4.0
exp(0)                                    // 1.0
log(1)                                    // 0.0，自然對數
log(1000, 10)                             // 3.0
```

### 分級

`bucket(值, 邊界, 標籤)`：邊界由小到大，標籤比邊界多一個。剛好等於邊界的值屬於右邊那一級。

```js
bucket(last.score, [50, 80], ["low", "mid", "high"])   // "high"，80 屬於右邊
bucket(79, [50, 80], ["low", "mid", "high"])           // "mid"
bucket(-1, [50, 80], ["low", "mid", "high"])           // "low"
```

### 型別轉換

```js
int("12")                                 // 12
int(3.9)                                  // 3
float("1.5")                              // 1.5
string(12)                                // "12"
bool("true")                              // true
int("abc")                                // 錯誤 conversion
int("")                                   // 錯誤 conversion
```

map 的值常是字串，轉換前先確認有值：

```js
has(last.params["retries"]) ? int(last.params["retries"]) : 0   // 12
has(last.params["age"]) ? int(last.params["age"]) : 0           // 0
```

內建函數不夠用時，可以請維護程式的人用 Rust 加入自訂函數，見 [`examples/custom_function.rs`](../examples/custom_function.rs)。

## 10. 一條規則用在多種型別

沒寫 `message` 的規則會套用到所有登記的型別，某個型別沒有的欄位讀成預設值。下面這條可以同時用在 `AuditEvent` 與 `Order`，因為兩者都有 `company_id`：

```yaml
id: busy-company
group_by: msg.company_id
when: last.company_id != "" && records.count() >= 100
```

要小心的是 [§5](#5-沒有值的時候) 的陷阱：`when: last.amount < 100` 對沒有 `amount` 的型別**永遠命中**。只想套用到特定型別時，請寫明 `message`；這樣欄位名稱也會檢查得更嚴格。

載入規則後的報告（`ReloadReport`）會列出每條規則套用到哪些型別，以及各型別缺少哪些欄位。

## 11. 錯誤

### 載入時的錯誤

規則在載入時就檢查，並一次列出所有錯誤。**任何一條有錯，整份都不會生效**，原本的規則繼續使用。

```yaml
id: big-spender
message: acme.Order
when: last.amout > 1000
```

```text
error[E003]: acme.Order 沒有欄位 `amout`
  規則 big-spender，when 第 1 行第 6 欄
  |
1 | last.amout > 1000
  |      ^^^^^
  = 建議：你是否要找 `amount`？
```

| 代碼 | 意義 | 常見原因 |
|---|---|---|
| E001 | 語法錯誤 | 括號或引號沒成對；用 `=` 而不是 `==` |
| E002 | 沒有這個名稱 | 欄位前面少了 `last.`；字串少了引號 |
| E003 | 沒有這個欄位 | 打錯字；用了 JSON 名稱（`userId`） |
| E004 | 欄位在不同型別間的型別不一致 | 寫明 `message` |
| E005 | 型別不符 | 拿數字和字串比較；enum 名稱打錯 |
| E006 | 沒有這個函數或方法 | 打錯字；`count(prev)` 要寫成 `prev.count()` |
| E007 | 函數的參數個數或型別不對 | |
| E008 | 常數參數無效 | regex、時區、單位寫錯；`bucket` 的標籤個數不對 |
| E009 | 名稱衝突 | 逐筆計算的名稱和外層相同；`let` 與 `emit` 同名但內容不同 |
| E010 | `let` 或 `emit` 互相引用，繞成一圈 | |
| E011 | 沒有登記這個 message type | |
| E012 | `id` 空白或重複 | |
| E013 | 運算式太長或太多層 | 拆成幾個 `let` |
| E014 | 這個段落不能這樣用 | `group_by` 裡用了 `last`；`when` 的結果不是 true／false |
| E015 | 保留給以後使用的語法 | `null`、`$name`、`??`、`if` |

### 執行時的錯誤

除以 0、數值溢位、轉換失敗這類要看到資料才知道的問題，只影響發生錯誤的那條規則：它這次不會命中，並出現在結果的 `errors` 裡，其他規則照常執行。

只有真正計算到的部分才會出錯，所以可以先檢查再計算：

```js
last.params["age"] != "" && int(last.params["age"]) > 18   // false
```

`errors` 裡的 `matched` 為 `true`，代表 `when` 已經成立，錯在 `emit`、`evidence` 或輸出分組的 key。這種情況等於漏掉一次命中，值得優先處理。

### 命中或沒命中的原因

請維護程式的人用 `explain` 執行這條規則，會列出每個運算式的結果：

```yaml
id: login-spike
message: acme.AuditEvent
when: last.type == "LOGIN_OK" && prev.count() > 3
```

```text
login-spike: MISS
when: last.type == "LOGIN_OK" && prev.count() > 3 → false
  last.type == "LOGIN_OK" → false
    last.type → EXPORT
  prev.count() > 3（沒有求值）
```

### 上限

每條規則每次最多計算 100 萬步，單一字串結果最多 1 MiB，超過會回報執行時的錯誤。單一運算式最長 64 KiB、最多 64 層，超過是 E013。這些是預設值，呼叫的程式可以調整。

一般規則離上限很遠。會碰到的通常是巢狀的逐筆計算，例如 `records.filter(r, prev.count(p, ...) > 1)` 在 1000 筆資料時要走訪一百萬次。

## 12. 常見寫法

**一段時間內達到次數**

```yaml
id: many-fails
message: acme.AuditEvent
group_by: msg.user_id
let:
  recent: records.filter(r, r.type == "LOGIN_FAIL" && r.ts >= now() - 10m)
when: last.type == "LOGIN_FAIL" && recent.count() >= 5
evidence: recent
```

先檢查 `last.type`，規則就只會在新的失敗發生時命中，不會因為後面其他事件再命中一次。

**和過去的平均比較**

```yaml
id: order-spike
message: acme.Order
group_by: [msg.company_id, msg.user_id]
let:
  average: prev.avg(p, p.amount)
when: prev.count() >= 3 && last.amount > average * 3
emit:
  ratio: round(last.amount / average, 2)
```

`prev.count() >= 3` 避免只有一兩筆紀錄時就下判斷，也確保平均不是「沒有資料」的 0。如果過去的金額可能全是 0，再加上 `average > 0`，否則 `ratio` 會除以 0。

**和自己平常最忙的一小時比較**

```yaml
id: unusual-export-burst
message: acme.AuditEvent
group_by: msg.user_id
let:
  exports: records.filter(r, r.type == "EXPORT")
  usual: exports.filter(r, r.ts < now() - 1d).busiest(r, r.ts, 1h).count()
  burst: exports.filter(r, r.ts >= now() - 1d).busiest(r, r.ts, 1h)
when: last.type == "EXPORT" && burst.count() >= 50 && burst.count() > usual * 3
emit:
  exported: burst.count()
  usual_peak: usual
evidence: burst
```

`burst.count() >= 50` 避免平常很少匯出的人，只多匯出幾次就命中。

**和上一次相比有變化**

```yaml
id: country-changed
message: acme.AuditEvent
group_by: msg.user_id
let:
  before: prev.filter(p, has(p.geo.country)).last()
when: >-
  has(last.geo.country) && has(before.geo.country)
  && before.geo.country != last.geo.country
  && last.ts - before.ts < 2h
emit:
  from: before.geo.country
  to: last.geo.country
```

**下班時間**

```yaml
id: off-hours-export
message: acme.AuditEvent
let:
  zone: '"Asia/Taipei"'
  local_hour: hour(last.ts, zone)
  weekend: weekday(last.ts, zone) >= 6
when: last.type == "EXPORT" && (weekend || local_hour < 8 || local_hour >= 20)
emit:
  local_time: format(last.ts, "%Y-%m-%d %H:%M", zone)
```

```json
{
  "rule_id": "off-hours-export",
  "tags": [],
  "key": [],
  "emit": { "local_time": "2026-03-01 19:50" },
  "evidence": [4]
}
```

**檢查 repeated 欄位**

```yaml
id: bulk-gift-cards
message: acme.Order
let:
  gift_cards: last.items.filter(i, i.sku.matches(r"^GIFT-\d+$"))
when: gift_cards.sum(i, i.qty) >= 10
emit:
  skus: gift_cards.map(i, i.sku)
```

**只在第一次出現時命中**

```yaml
id: new-country
message: acme.AuditEvent
group_by: msg.user_id
when: has(last.geo.country) && prev.count() > 0 && !prev.any(p, p.geo.country == last.geo.country)
```

引擎不會記得之前的批次，「第一次」只看這批資料裡有的紀錄。

## 13. 寫在 YAML 裡

規則可以存成 YAML 或 JSON。YAML 比較好讀，但有些符號在 YAML 裡有別的意思。遇到下列情況，請用單引號把整個運算式包起來，裡面的字串改用雙引號：

| 情況 | 正確寫法 | 不加單引號會怎樣 |
|---|---|---|
| 以 `!` 開頭 | `when: '!has(last.geo)'` | 整個 `!has(last.geo)` 被當成 YAML 標記而消失，變成空的運算式（E001） |
| 以引號開頭 | `zone: '"Asia/Taipei"'` | 引號被 YAML 拿掉，運算式變成 `Asia/Taipei` |
| 以 `[` 開頭 | `watched: '["TW", "JP"]'` | 被當成 YAML 的 list，讀取失敗 |
| 含有冒號加空白 | `level: 'last.score > 90 ? "high" : "low"'` | 讀取失敗 |
| 含有空白加 `#` | `when: 'last.note == "ticket #1"'` | 從 `#` 開始被當成註解，剩下 `last.note == "ticket` |
| 只有數字、true 或 false | `limit: "100"` | 是否讀得到要看用哪個 YAML 套件；JSON 則一定要加引號 |

較長的運算式用 `>-`，後面縮排的每一行都屬於它，也不需要加引號：

```yaml
id: long-condition
message: acme.AuditEvent
let:
  limit: "100"
  watched: '["TW", "JP"]'
when: >-
  last.type == "EXPORT"
  && (last.geo.country in watched || last.score > limit)
  && (last.score > 90 ? "high" : "normal") == "normal"
```
