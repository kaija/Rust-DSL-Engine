# 從 filter-dsl 遷移

給手上有 [filter-dsl](https://github.com/kaija/filter-dsl) 運算式、要改寫成 protorule 規則的人。語法細節見 [LANGUAGE.md](LANGUAGE.md)。

兩者不相容，沒有自動轉換。多數運算式可以逐一對照改寫；**[行為不同的地方](#行為不同的地方)請務必看過**，那些寫法看起來一樣，結果卻不同。

本文的 protorule 範例都由測試編譯過；後面有 `//` 結果的，是用 LANGUAGE.md 的範例資料求值。

## 觀念差異

| | filter-dsl | protorule 的做法 |
|---|---|---|
| 輸入 | 一個使用者的 profile、visits、events | 一批同型別的 protobuf message，最後一筆是觸發事件 |
| 目前這一筆 | 由 `COUNT("...")` 等函數在背後設定 | 自己取名：`records.count(r, r.score > 3)` 的 `r` |
| 條件 | 包在字串裡，引號要跳脫 | 直接寫，和其他運算式一起檢查 |
| 沒有值 | null | 型別的預設值，用 `has()` 分辨 |
| 型別 | 執行時才檢查，時間是字串 | 載入時檢查，時間是 timestamp |
| 結果 | 運算式的值 | `when` 決定是否命中，`emit` 輸出值 |

`PROFILE` 沒有對應的來源，因為引擎只看傳入的 message。需要使用者資料時，請在產生 message 時帶進去。`VISIT` 也一樣：把 visit 當成另一種 message，或放在 message 的欄位裡。

## 步驟

1. 決定用哪個 message type，並列出 `EVENT("…")`、`PARAM("…")` 各對應哪個欄位。
2. 找出最外層。結果是 true／false 的放 `when`；其他的（例如 `BUCKET(...)`）放 `emit`，再決定 `when` 是什麼，都要輸出就寫 `when: "true"`。
3. 由內往外改寫，見下面的對照表。
4. 對照[行為不同的地方](#行為不同的地方)逐項檢查。
5. 用同一份資料分別執行新舊規則，比對結果。

## 對照表

右欄的 `last`、`records`、`r` 依情況替換：在 `COUNT("...")` 這類條件裡的是 `r`，其他地方通常是 `last`。

### 邏輯與比較

| filter-dsl | protorule |
|---|---|
| `AND(a, b, c)` | `last.score > 1 && last.score < 9 && last.user_id != ""` |
| `OR(a, b)` | `last.score > 9 \|\| last.user_id == "amy"` |
| `NOT(a)` | `!(last.score > 9)` |
| `EQ(a, b)`、`NEQ(a, b)` | `last.user_id == "amy"`、`last.user_id != "amy"` |
| `GT(a, b)`、`GTE(a, b)` | `last.score > 5`、`last.score >= 5` |
| `LT(a, b)`、`LTE(a, b)` | `last.score < 5`、`last.score <= 5` |
| `OR(EQ(x, "TW"), EQ(x, "JP"))` | `last.geo.country in ["TW", "JP"]` |

### 取得資料

| filter-dsl | protorule |
|---|---|
| `EVENT("user_id")`、`PROFILE("user_id")`、`VISIT("user_id")` | `last.user_id` |
| `PARAM("utm_campaign")` | `last.params["utm_campaign"]` |
| `ACTION_TIME()` | `last.ts` |

### 集合

| filter-dsl | protorule |
|---|---|
| `COUNT()` | `records.count()` |
| `COUNT("條件")` | `records.count(r, r.type == "EXPORT")` |
| `SUM("條件")`、`AVG("條件")` | `records.filter(r, r.type == "EXPORT").sum(r, r.bytes_out)`、`records.filter(r, r.type == "EXPORT").avg(r, r.bytes_out)` |
| `MIN(c)`、`MAX(c)` | `records.min(r, r.score)`、`records.max(r, r.score)` |
| `UNIQUE(c)` | `records.unique(r, r.user_id)` |
| `TOP(c, "country")` | `records.top(r, r.geo.country, 1).first()` |
| `TOP(c, "country", 3)` | `records.top(r, r.geo.country, 3)` |
| `WHERE(c, "條件")`、`IF("條件")` | `records.filter(r, r.score > 3)` |
| `BY(field)` | 規則的分組段落 group_by，或 `records.unique(r, r.user_id)` |

### 時間

| filter-dsl | protorule |
|---|---|
| `NOW()` | `now()` |
| `WEEKDAY(t)` | `weekday(last.ts)`，同樣是 1 為星期一、7 為星期日 |
| `YEAR(t)`、`MONTH(t)`、`DAY_OF_MONTH(t)` | `year(last.ts)`、`month(last.ts)`、`day(last.ts)` |
| `DATE_FORMAT(t, "yyyy-MM-dd")` | `format(last.ts, "%Y-%m-%d")` |
| `DATE_DIFF(a, b, "D")` | `date_diff(now(), last.ts, "day")` |
| `IN_RECENT_DAYS(30)` | `records.filter(r, r.ts >= now() - 30d && r.ts <= now())` |
| `FROM(30, "D")`、`TO(7, "D")` | `records.filter(r, r.ts >= now() - 30d && r.ts <= now() - 7d)` |
| `IS_RECURRING("login", 3, 90)` | `records.count(r, r.type == "LOGIN_OK" && r.ts >= now() - 90d && r.ts <= now()) >= 3` |

單位的對照：`M` 是 `"minute"`、`H` 是 `"hour"`、`D` 是 `"day"`、`W` 是 `"week"`、`MO` 是 `"month"`、`Y` 是 `"year"`。**`M` 是分鐘**，不是月。

日期格式的對照：

| Java | strftime |
|---|---|
| `yyyy`、`MM`、`dd` | `%Y`、`%m`、`%d` |
| `HH`、`mm`、`ss` | `%H`、`%M`、`%S` |
| `EEEE`、`EEE` | `%A`、`%a` |

### 字串

| filter-dsl | protorule |
|---|---|
| `CONTAINS(s, x)`、`STARTS_WITH(s, x)`、`ENDS_WITH(s, x)` | `contains(last.note, "a")`、`starts_with(last.note, "a")`、`ends_with(last.note, "a")` |
| `REGEX_MATCH(s, "a+")` | `matches(last.note, "^(?:a+)$")` |
| `UPPER(s)`、`LOWER(s)`、`TRIM(s)` | `upper(last.note)`、`lower(last.note)`、`trim(last.note)` |
| `REPLACE(s, a, b)` | `replace(last.note, "a", "b")` |
| `SPLIT(s, ",")` | `split(last.note, ",")` |
| `SUBSTRING(s, 0, 3)` | `substring(last.note, 0, 3)` |
| `LENGTH(s)` | `length(last.note)` |
| `CONCAT(a, b)` | `concat(last.user_id, "-", last.note)`，或用 `last.user_id + "-" + last.note` |

### 數學、轉型與分級

| filter-dsl | protorule |
|---|---|
| `ADD(a, b)`、`SUBTRACT(a, b)`、`MULTIPLY(a, b)` | `last.score + 1`、`last.score - 1`、`last.score * 2` |
| `DIVIDE(a, b)`、`MOD(a, b)` | `last.score / 2`、`last.score % 2` |
| `ABS(x)`、`ROUND(x, 2)`、`CEIL(x)`、`FLOOR(x)` | `abs(last.score)`、`round(last.score / 7, 2)`、`ceil(1.2)`、`floor(1.2)` |
| `POW(x, y)`、`SQRT(x)`、`LOG(x)`、`EXP(x)` | `pow(2, 3)`、`sqrt(4)`、`log(2)`、`exp(1)` |
| `TO_NUMBER(x)` | `int(last.params["retries"])` 或 `float("1.5")` |
| `TO_STRING(x)`、`TO_BOOLEAN(x)` | `string(last.score)`、`bool("true")` |
| `BUCKET(x, [[0, 100, "low"], [100, 500, "mid"]])` | `bucket(last.score, [100], ["low", "mid"])` |

沒有內建的函數：`CONVERT_UNIT` 直接用除法（分轉元是 `/ 100`）；`REVERSE` 需要時寫[自訂函數](../examples/custom_function.rs)。

## 行為不同的地方

### 欄位沒有值

filter-dsl 讀到 null，之後的函數各有各的處理方式；protorule 讀到預設值繼續算。`LT(EVENT("score"), 10)` 改成 `last.score < 10` 之後，沒有 `score` 的資料**會命中**。需要排除時加上 `has`：

```js
prev.count(p, p.score < 10)                     // 3，包含兩筆沒有 score 的
prev.count(p, has(p.score) && p.score < 10)     // 1
```

### 除以 0

filter-dsl 的 `DIVIDE`、`MOD` 除以 0 得到 null。protorule 的這條規則會回報錯誤，不會命中。先檢查分母：

```js
1 / 0                                           // 錯誤 division_by_zero
prev.count() > 0 ? 100 / prev.count() : 0       // 25.0
```

### `SUM()` 加總什麼

filter-dsl 的 `SUM("條件")` 會把符合的事件裡**所有數值參數**加在一起，包括數量、編號等不該加的。protorule 要寫明加總哪個欄位。新舊結果不同時，通常新的才是原本想要的。

### regex

`REGEX_MATCH` 要整串符合，`matches` 只要有一段符合。原本的 pattern 要改寫成 `^(?:…)$`；只加 `^` 和 `$` 而沒有括號時，`a|b` 會變成 `^a` 或 `b$`。

```js
matches("caat", "a+")                           // true
matches("caat", "^(?:a+)$")                     // false
```

Rust 的 regex 保證執行時間不會暴增，因此不支援反向參照（`\1`）與環視（`(?=…)`）。用到這些的規則載入時會是 E008：

```js
matches("aa", r"(a)\1")                          // E008
```

### 時間條件的範圍

`IN_RECENT_DAYS`、`IS_RECURRING` 都包含「不晚於現在」，未來的事件不算。改寫時若只寫 `r.ts >= now() - 30d`，未來的事件會算進去；上面的對照表已經補上 `r.ts <= now()`。

filter-dsl 會略過時間格式不正確的事件。protobuf 的時間沒有格式問題，但沒設定時是 1970 年，自然不在範圍內。

### `DATE_DIFF` 的月與年

filter-dsl 以 30 天算一個月、365 天算一年；protorule 依日曆計算：

```js
date_diff(timestamp("2026-03-01T00:00:00Z"), timestamp("2026-02-01T00:00:00Z"), "month")   // 1，filter-dsl 是 0（28 天）
```

要維持原本的結果，請用天數相除：`int(date_diff(a, b, "day") / 30)`。

### `TO_BOOLEAN` 與條件

`TO_BOOLEAN` 接受幾乎任何值：0、空字串、`"no"`、`"0"` 是 false，其他是 true。`bool()` 只接受 `"true"` 與 `"false"`，其他是錯誤。條件也必須真的是 bool，數字與字串不會自動變成 true／false：

```js
bool("yes")                                     // 錯誤 conversion
last.params["os"] in ["true", "yes", "1"]       // false，把可接受的寫法列出來
last.score                                      // 80
!last.score                                     // E005
last.score != 0                                 // true
```

### `TO_NUMBER`

會先去除前後空白；`int()`、`float()` 不會。也要自己選擇結果是整數或浮點數。

```js
int(" 12 ")                                     // 錯誤 conversion
int(trim(" 12 "))                               // 12
```

### `ROUND`

filter-dsl 用十進位計算，protorule 用浮點數。剛好在中間的值可能不同：

```js
round(1.005, 2)                                 // 1.0，filter-dsl 是 1.01
round(2.5)                                      // 3.0，兩者相同
```

### `BUCKET` 範圍之外的值

filter-dsl 的值不在任何區間時得到 null。protorule 的區間沒有空隙：比第一個邊界小的屬於第一級，大於等於最後一個邊界的屬於最後一級。原本的上下限有意義時，請另外檢查，或多加一個標籤：

```js
bucket(-5, [0, 100], ["invalid", "low", "high"])   // "invalid"
```

### `TOP` 的結果

`TOP(c)` 與 `TOP(c, "p")` 直接得到值，`top` 一律得到 list，要取一個值請接 `.first()`。

### 字串長度與位置

`LENGTH` 與 `SUBSTRING` 依 UTF-16 計算，一個表情符號算 2；protorule 一個字元算 1。中文與英文的結果相同。

```js
length("規則🎉")                                 // 3，filter-dsl 是 4
```

`SPLIT(s, "")` 會拆成單一字元；`split` 的分隔字串不能是空的。

### 錯誤

filter-dsl 在 `COUNT("...")` 這類條件裡，對單筆計算失敗會默默略過那一筆。protorule 會讓整條規則回報錯誤，不會少算資料而沒人知道。改寫後若出現 `errors`，表示原本就有資料被略過，請用 `has` 或 `? :` 處理那些資料。

## 完整範例

以下取自 filter-dsl 的使用案例，欄位換成 `acme.AuditEvent` 與 `acme.Order`。

**一年內匯出超過 5 次**

```text
GT(COUNT("AND(EQ(EVENT(\"eventName\"), \"export\"), IN_RECENT_DAYS(365))"), 5)
```

```yaml
id: frequent-exporter
message: acme.AuditEvent
group_by: msg.user_id
when: records.count(r, r.type == "EXPORT" && r.ts >= now() - 365d && r.ts <= now()) > 5
```

**依消費總額分級**

```text
BUCKET(SUM("EQ(EVENT(\"eventName\"), \"purchase\")"),
       [[0, 100, "low"], [100, 500, "medium"], [500, 2000, "high"], [2000, 10000, "vip"]])
```

```yaml
id: spending-tier
message: acme.Order
group_by: msg.user_id
when: "true"
emit:
  total: records.sum(r, r.amount)
  tier: bucket(total, [100, 500, 2000], ["low", "medium", "high", "vip"])
```

**30 天內有幾天是活躍的**

```text
DIVIDE(COUNT(UNIQUE("AND(EQ(EVENT(\"eventType\"), \"action\"), IN_RECENT_DAYS(30))")), 30)
```

原本的寫法算的是不重複的事件，不是天數。改寫時先把時間換成日期：

```yaml
id: active-ratio
message: acme.AuditEvent
group_by: msg.user_id
let:
  recent: records.filter(r, r.ts >= now() - 30d && r.ts <= now())
  active_days: recent.unique(r, date(r.ts)).count()
when: "true"
emit:
  ratio: round(active_days / 30, 3)
```

```json
{
  "rule_id": "active-ratio",
  "tags": [],
  "key": ["amy"],
  "emit": { "ratio": 0.033 },
  "evidence": [4]
}
```

**週末有活動**

```text
GT(COUNT("OR(EQ(WEEKDAY(EVENT(\"timestamp\")), 6), EQ(WEEKDAY(EVENT(\"timestamp\")), 7))"), 0)
```

```yaml
id: weekend-activity
message: acme.AuditEvent
group_by: msg.user_id
when: records.any(r, weekday(r.ts, "Asia/Taipei") >= 6)
```

`any` 找到一筆就停，比算出總數快。`WEEKDAY` 固定用 UTC，這裡可以指定時區。

**常用的作業系統**

```text
TOP(userData.visits, 'os', 3)
```

```yaml
id: top-os
message: acme.AuditEvent
group_by: msg.user_id
let:
  known: records.filter(r, has(r.params["os"]))
when: known.count() > 0
emit:
  top_os: known.top(r, r.params["os"], 3)
```

**多個條件**

```text
AND(GT(COUNT("EQ(EVENT(\"eventName\"), \"purchase\")"), 10),
    GT(SUM("EQ(EVENT(\"eventName\"), \"purchase\")"), 2000),
    OR(EQ(PROFILE("country"), "US"), EQ(PROFILE("country"), "UK")))
```

```yaml
id: high-value
message: acme.Order
group_by: msg.user_id
when: >-
  last.country in ["US", "UK"]
  && records.count() > 10
  && records.sum(r, r.amount) > 2000
```

把只看 `last` 的條件放在最前面，不成立時就不必計算整批資料。
