//! 設計文件 §6 到 §9 的每一條規則，寫成「運算式與預期結果」的表格。
//!
//! 只使用公開 API 與 protobuf 資料。`src/functions/tests.rs` 會檢查每個內建函數與集合方法
//! 都有出現在這裡的運算式中。
#![allow(clippy::unwrap_used, clippy::panic)]

mod common;

use common::{audit, message_from, options, order, pool_types, rules, schema, schema_types};
use prost_reflect::{DynamicMessage, ReflectMessage, Value as Proto};
use protorule::{Engine, Env, EvalOptions, EvalResult};
use serde_json::{Value as Json, json};

/// 把每個運算式各放進一條規則的 `emit`，一次求值。
fn run(batch: &[DynamicMessage], options: &EvalOptions, sources: &[&str]) -> Vec<Json> {
    let name = batch[0].descriptor().full_name().to_owned();
    let schema = if name.starts_with("acme.types.") { schema_types() } else { schema() };
    let rule = |(index, source): (usize, &&str)| json!({ "id": format!("{index}"), "message": name, "when": "true", "emit": { "x": source } });
    let all = sources.iter().enumerate().map(rule).collect();
    let env = Env::builder().schema(schema).build().unwrap();
    let engine = Engine::new(env, rules(all)).unwrap_or_else(|errors| panic!("{errors}"));
    let EvalResult { hits, errors, .. } = engine.eval(batch, options).unwrap();
    let mut results = vec![Json::Null; sources.len()];
    for hit in hits {
        results[hit.rule_id.parse::<usize>().unwrap()] =
            serde_json::to_value(&hit.emit["x"]).unwrap();
    }
    for error in errors {
        results[error.rule_id.parse::<usize>().unwrap()] =
            json!({ "error": serde_json::to_value(&error.kind).unwrap() });
    }
    results
}

#[track_caller]
fn table_with(options: &EvalOptions, batch: &[DynamicMessage], cases: &[(&str, Json)]) {
    let sources: Vec<_> = cases.iter().map(|(source, _)| *source).collect();
    let results = run(batch, options, &sources);
    let wrong: Vec<_> = cases
        .iter()
        .zip(&results)
        .filter(|((_, expected), actual)| expected != *actual)
        .map(|((source, expected), actual)| format!("{source}\n  預期 {expected}\n  得到 {actual}"))
        .collect();
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

#[track_caller]
fn table(batch: &[DynamicMessage], cases: &[(&str, Json)]) {
    table_with(&options(), batch, cases);
}

fn error(kind: impl Into<Json>) -> Json {
    json!({ "error": kind.into() })
}

fn function(message: &str) -> Json {
    error(json!({ "function": message }))
}

fn conversion(message: &str) -> Json {
    error(json!({ "conversion": message }))
}

const EPOCH: &str = "1970-01-01T00:00:00Z";
const NOON: &str = "2026-03-01T12:00:00Z";

/// 三筆：score 是 1、未設定、5；user_id 是 a、b、a。
fn events() -> Vec<DynamicMessage> {
    vec![
        audit(
            r#"{"companyId": "c1", "userId": "a", "score": 1, "type": "LOGIN_FAIL", "bytesOut": "7",
                "ts": "2026-03-01T10:00:00Z", "elapsed": "10s"}"#,
        ),
        audit(
            r#"{"companyId": "c1", "userId": "b", "type": "LOGIN_OK",
                "ts": "2026-03-01T11:00:00Z"}"#,
        ),
        audit(
            r#"{"companyId": "c2", "userId": "a", "score": 5, "type": "EXPORT", "bytesOut": "3",
                "ts": "2026-03-01T11:30:00Z", "elapsed": "20s", "geo": {"country": "TW"},
                "params": {"utm": "ads", "n": "12"}, "codes": {"1": "one"}, "note": ""}"#,
        ),
    ]
}

/// 只有一筆，所以 `prev` 是空的。
fn alone() -> Vec<DynamicMessage> {
    vec![audit(r#"{"score": 5, "userId": "u"}"#)]
}

fn types(json: &str) -> Vec<DynamicMessage> {
    vec![message_from(&pool_types(), "acme.types.All", json)]
}

fn amounts(values: &[f64]) -> Vec<DynamicMessage> {
    let amount = |value: &f64| {
        let mut message = order("{}");
        message.set_field_by_name("amount", Proto::F64(*value));
        message
    };
    values.iter().map(amount).collect()
}

/// §6.2 的對應表，以及哪些欄位有 presence。
#[test]
fn protobuf_types() {
    let schema = schema_types();
    let all = schema.message("acme.types.All").unwrap();
    let field = |name: &str| {
        let field = all.field(name).unwrap_or_else(|| panic!("{name}"));
        format!("{}{}", field.ty, if field.has_presence { "?" } else { "" })
    };
    for (names, expected) in [
        ("v_bool", "bool"),
        ("v_int32 v_int64 v_sint32 v_sint64 v_sfixed32 v_sfixed64", "int"),
        ("v_uint32 v_uint64 v_fixed32 v_fixed64", "uint"),
        ("v_float v_double", "float"),
        ("v_string", "string"),
        ("v_bytes", "bytes"),
        ("v_color", "acme.types.Color"),
        ("v_time", "timestamp?"),
        ("v_span", "duration?"),
        ("w_bool", "bool?"),
        ("w_int32 w_int64 o_int c_int", "int?"),
        ("w_uint32 w_uint64", "uint?"),
        ("w_float w_double", "float?"),
        ("w_string o_string c_string", "string?"),
        ("w_bytes", "bytes?"),
        ("inner c_inner", "acme.types.Inner?"),
        ("child", "acme.types.All?"),
        ("any_struct", "google.protobuf.Struct?"),
        ("any_message", "google.protobuf.Any?"),
        ("numbers", "list<int>"),
        ("colors", "list<acme.types.Color>"),
        ("inners", "list<acme.types.Inner>"),
        ("by_string", "map<string, int>"),
        ("by_int", "map<int, string>"),
        ("by_uint", "map<uint, acme.types.Inner>"),
        ("by_bool", "map<bool, string>"),
    ] {
        for name in names.split(' ') {
            assert_eq!(field(name), expected, "{name}");
        }
    }

    let batch = types(
        r#"{
            "vBool": true, "vInt32": -1, "vInt64": "-9223372036854775808", "vSint32": -3,
            "vSint64": "-4", "vSfixed32": -5, "vSfixed64": "-6", "vUint32": 7,
            "vUint64": "18446744073709551615", "vFixed32": 9, "vFixed64": "10", "vFloat": 1.5,
            "vDouble": 2.5, "vString": "文", "vBytes": "AAH/", "vColor": "BLUE",
            "vTime": "2026-01-02T03:04:05.5Z", "vSpan": "-1.5s",
            "wBool": false, "wInt32": 0, "wUint64": "4", "wFloat": 0.5, "wString": "", "wBytes": "AAH/",
            "oInt": 0, "cString": "picked", "numbers": [3, 0, 5], "colors": ["RED", "BLUE"],
            "inners": [{"n": 1}, {}], "byString": {"a": 1, "zero": 0}, "byInt": {"-2": "x"},
            "byUint": {"4294967295": {"n": 6}}, "byBool": {"false": "no"}, "child": {"inner": {"n": 9}},
            "anyStruct": {"k": "v"}
        }"#,
    );
    table(
        &batch,
        &[
            ("last.v_bool", json!(true)),
            ("[last.v_int32, last.v_int64]", json!([-1, i64::MIN])),
            (
                "[last.v_sint32, last.v_sint64, last.v_sfixed32, last.v_sfixed64]",
                json!([-3, -4, -5, -6]),
            ),
            ("[last.v_uint32, last.v_uint64]", json!([7, u64::MAX])),
            ("[last.v_fixed32, last.v_fixed64]", json!([9, 10])),
            ("[last.v_float, last.v_double]", json!([1.5, 2.5])),
            ("last.v_string", json!("文")),
            ("last.v_bytes", json!([0, 1, 255])),
            ("last.v_color", json!("BLUE")),
            ("last.v_time", json!("2026-01-02T03:04:05.5Z")),
            ("last.v_span", json!("-PT1.5S")),
            ("[last.w_bool, last.w_uint64 == 4, last.w_float == 0.5]", json!([false, true, true])),
            // 包裝型別、optional 與 oneof 分得出「設成預設值」
            (
                "[has(last.w_bool), has(last.w_int32), has(last.w_string)]",
                json!([true, true, true]),
            ),
            (
                "[has(last.w_int64), has(last.w_double), has(last.o_string)]",
                json!([false, false, false]),
            ),
            ("has(last.o_int)", json!(true)),
            (
                "[has(last.c_int), has(last.c_string), has(last.c_inner)]",
                json!([false, true, false]),
            ),
            ("last.c_string", json!("picked")),
            ("last.numbers", json!([3, 0, 5])),
            ("last.colors", json!(["RED", "BLUE"])),
            ("last.inners.map(i, i.n)", json!([1, 0])),
            (
                "[last.by_string['a'], last.by_string['zero'], last.by_string['b']]",
                json!([1, 0, 0]),
            ),
            ("last.by_int[-2]", json!("x")),
            ("last.by_uint[4294967295].n", json!(6)),
            ("last.by_bool[false]", json!("no")),
            ("last.child.inner.n", json!(9)),
            ("has(last.any_struct) && !has(last.any_message)", json!(true)),
        ],
    );
}

/// §6.3 的預設值。
#[test]
fn defaults() {
    table(
        &types("{}"),
        &[
            ("last.v_bool", json!(false)),
            ("last.v_int64", json!(0)),
            ("last.v_uint64", json!(0)),
            ("last.v_double", json!(0.0)),
            ("last.v_string", json!("")),
            ("last.v_bytes", json!([])),
            ("last.numbers", json!([])),
            ("last.by_string.length()", json!(0)),
            ("last.v_time", json!(EPOCH)),
            ("last.v_span", json!("PT0S")),
            ("last.v_color", json!("COLOR_UNSPECIFIED")),
            ("last.child.child.inner.n", json!(0)),
            ("last.w_double", json!(0.0)),
        ],
    );
    // proto2 自訂的預設值，在沒有資料的 message 裡也一樣
    let legacy = |json: &str| vec![message_from(&pool_types(), "acme.types.Legacy", json)];
    table(
        &legacy("{}"),
        &[
            ("[last.retries, last.child.retries, prev[0].retries]", json!([3, 3, 3])),
            ("last.region + last.child.region", json!("twtw")),
            ("[last.level, last.plain]", json!(["HIGH", "LOW"])),
            ("has(last.retries) || has(last.level) || has(last.child.retries)", json!(false)),
        ],
    );
    table(
        &legacy(r#"{"retries": 0, "region": "", "child": {}}"#),
        &[
            ("last.retries", json!(0)),
            ("last.region", json!("")),
            ("[has(last.retries), has(last.region), has(last.child)]", json!([true, true, true])),
        ],
    );
    // 每一種「沒有值」
    table(
        &events(),
        &[
            ("prev[1].score", json!(0)),
            ("prev[1].geo.country", json!("")),
            ("last.params['nope']", json!("")),
            ("last.codes[2]", json!("")),
            ("prev[2].score", json!(0)),
            ("prev[9].geo.country", json!("")),
            ("prev[9].type", json!("EVENT_TYPE_UNSPECIFIED")),
            ("[1, 2][5]", json!(0)),
            ("['a'][1]", json!("")),
            ("prev[9].params['utm']", json!("")),
        ],
    );
    // 沒寫 `message` 時，別的型別才有的欄位
    let env = Env::builder().schema(schema()).build().unwrap();
    let open = json!([{ "id": "r", "when": "!has(last.amount) && !has(last.items)", "emit": {
        "amount": "last.amount", "items": "last.items.count()", "sku": "last.items.first().sku",
        "points": "last.points + 1",
    }}]);
    let result = Engine::new(env, rules(open)).unwrap().eval(&alone(), &options()).unwrap();
    assert_eq!(
        serde_json::to_value(&result.hits[0].emit).unwrap(),
        json!({ "amount": 0.0, "items": 0, "sku": "", "points": 1 })
    );
}

/// §6.3 的 `has()` 表。
#[test]
fn has() {
    table(
        &events(),
        &[
            // 有 presence：看有沒有設定
            ("[has(last.score), has(prev[1].score)]", json!([true, false])),
            ("[has(last.note), last.note == '']", json!([true, true])),
            ("[has(last.geo), has(prev[0].geo)]", json!([true, false])),
            // 沒有 presence：看值是不是預設值
            ("[has(last.bytes_out), has(prev[1].bytes_out)]", json!([true, false])),
            ("[has(last.geo.country), has(last.geo.city)]", json!([true, false])),
            // map 與 list：看是不是空的
            ("[has(last.params), has(prev[0].params)]", json!([true, false])),
            // 索引與 key
            ("[has(prev[0]), has(prev[1]), has(prev[2])]", json!([true, true, false])),
            ("[has([0][0]), has([0][1])]", json!([true, false])),
            ("[has(last.params['utm']), has(last.params['x'])]", json!([true, false])),
            ("[has(last.codes[1]), has(last.codes[0])]", json!([true, false])),
            // 父 message 沒有值
            ("[has(prev[0].geo.country), has(prev[9].score)]", json!([false, false])),
        ],
    );
    let zero = [audit(r#"{"score": 0, "bytesOut": "0", "params": {"empty": ""}}"#)];
    table(
        &zero,
        &[
            ("[has(last.score), has(last.bytes_out)]", json!([true, false])),
            ("has(last.params['empty'])", json!(true)),
        ],
    );
    let lists = [order(r#"{"items": [{}]}"#)];
    table(
        &lists,
        &[
            (
                "[has(last.items), has(last.items[0]), has(last.items[1])]",
                json!([true, true, false]),
            ),
            ("[has(last.items[0].sku), has(last.items[1].sku)]", json!([false, false])),
        ],
    );
}

/// §6.4 常數與自動轉型。
#[test]
fn literals_and_conversions() {
    table(
        &events(),
        &[
            ("last.bytes_out + 1", json!(4)),
            // 負的常數不能當 uint，兩邊都轉成 float
            ("last.bytes_out + -1", json!(2.0)),
            ("last.score + 0.5", json!(5.5)),
            ("sqrt(prev[0].score)", json!(1.0)),
            ("sqrt(4)", json!(2.0)),
            ("[1, 2.5]", json!([1.0, 2.5])),
            ("[last.score, 1.5]", json!([5.0, 1.5])),
            ("[last.bytes_out, 1]", json!([3, 1])),
            ("[last.bytes_out, last.score]", json!([3.0, 5.0])),
            ("true ? 1 : 2.5", json!(1.0)),
            ("last.score in []", json!(false)),
            ("true ? [] : [1]", json!([])),
            ("last.type == 'EXPORT'", json!(true)),
            ("'EXPORT' != last.type", json!(false)),
            ("last.type in ['LOGIN_OK', 'EXPORT']", json!(true)),
            ("int(last.type) == 3", json!(true)),
            ("string(last.type).lower()", json!("export")),
            ("last.type == prev[0].type", json!(false)),
        ],
    );
}

/// §7.1 算術。
#[test]
fn arithmetic() {
    table(
        &events(),
        &[
            ("last.score + 2 * 3 - 1", json!(10)),
            ("last.bytes_out * 2", json!(6)),
            // uint 相減是 int，可以是負的
            ("last.bytes_out - prev[0].bytes_out", json!(-4)),
            ("prev[0].bytes_out - last.bytes_out", json!(4)),
            ("last.score + last.bytes_out", json!(8.0)),
            ("last.score - last.bytes_out", json!(2.0)),
            ("last.score * last.bytes_out", json!(15.0)),
            ("last.score * 1.5", json!(7.5)),
            // 除法一律是 float
            ("6 / 3", json!(2.0)),
            ("7 / 2", json!(3.5)),
            ("prev[0].bytes_out / 2", json!(3.5)),
            // 餘數的正負號與被除數相同
            ("[7 % 3, -7 % 3, 7 % -3, -7 % -3]", json!([1, -1, 1, -1])),
            ("prev[0].bytes_out % 4", json!(3)),
            ("[-last.score, -last.bytes_out]", json!([-5, -3])),
            ("[-1.5, -(1.5 + 1)]", json!([-1.5, -2.5])),
            ("-last.elapsed", json!("-PT20S")),
            ("'a' + '中' + \"\"", json!("a中")),
            ("last.ts + 30m", json!("2026-03-01T12:00:00Z")),
            ("last.ts - 30m", json!("2026-03-01T11:00:00Z")),
            ("last.ts - prev[0].ts", json!("PT1H30M")),
            ("prev[0].ts - last.ts", json!("-PT1H30M")),
            ("[last.elapsed + 1m, last.elapsed - 1m]", json!(["PT1M20S", "-PT40S"])),
        ],
    );
    table(
        &events(),
        &[
            ("1 / 0", error("division_by_zero")),
            ("1.5 / 0.0", error("division_by_zero")),
            ("last.score % 0", error("division_by_zero")),
            ("last.bytes_out % 0", error("division_by_zero")),
            ("9223372036854775807 + last.score", error("overflow")),
            ("-9223372036854775808 - last.score", error("overflow")),
            ("9223372036854775807 * last.score", error("overflow")),
            ("18446744073709551615 + last.bytes_out", error("overflow")),
            ("18446744073709551615 - last.bytes_out", error("overflow")),
            ("-18446744073709551615", error("overflow")),
            ("last.ts + 9999999w", error("overflow")),
            ("1e308 * 10", error("non_finite")),
            ("-1e308 - 1e308", error("non_finite")),
            // 比較大小之前就出錯
            ("1 / 0 > 0 || true", error("division_by_zero")),
        ],
    );
    // 資料本身的 NaN 與無限大照常傳遞
    table(
        &amounts(&[f64::NAN, f64::INFINITY]),
        &[
            ("last.amount * 2 == last.amount", json!(true)),
            ("last.amount - last.amount == 0", json!(false)),
            ("prev[0].amount + 1 != 0", json!(true)),
            ("last.amount / 0", error("division_by_zero")),
        ],
    );
}

/// §7 開頭的求值順序與短路。
#[test]
fn evaluation_order() {
    table(
        &events(),
        &[
            ("false && 1 / 0 > 0", json!(false)),
            ("true || 1 / 0 > 0", json!(true)),
            ("true ? 1 : 1 % 0", json!(1)),
            ("false ? 1 % 0 : 2", json!(2)),
            (
                "[last.score > 1 ? 'hi' : 'lo', prev[1].score > 1 ? 'hi' : 'lo']",
                json!(["hi", "lo"]),
            ),
            ("true || false && false", json!(true)),
            ("!false && !(true && false)", json!(true)),
            ("true && 1 / 0 > 0", error("division_by_zero")),
        ],
    );
}

/// §7.2 比較。
#[test]
fn comparisons() {
    let bytes = types(r#"{"vBytes": "AAH/", "wBytes": "AAH/"}"#);
    table(
        &bytes,
        &[
            ("last.v_bytes == last.w_bytes", json!(true)),
            ("last.v_bytes != last.child.v_bytes", json!(true)),
        ],
    );
    table(
        &events(),
        &[
            ("(last.score > 1) == true", json!(true)),
            ("[last.score == 5, last.score != 5, last.score == 5.0]", json!([true, false, true])),
            ("last.user_id == prev[0].user_id", json!(true)),
            ("last.ts == timestamp('2026-03-01T11:30:00Z')", json!(true)),
            ("last.elapsed == 20s", json!(true)),
            ("[1 < 2, 2 <= 2, 1 > 2, 2 >= 3]", json!([true, true, false, false])),
            ("[last.ts > prev[1].ts, last.elapsed < prev[0].elapsed]", json!([true, false])),
            // 字串依位元組比較，不是字典順序
            ("['Z' < 'a', 'a' < 'ab', '~' < '中']", json!([true, true, true])),
            // 跨型別的比較是精確的，轉成 float 會得到錯的答案
            ("9007199254740993 > 9007199254740992.0", json!(true)),
            ("9007199254740993 == 9007199254740992.0", json!(false)),
            ("9223372036854775807 < 9223372036854775808.0", json!(true)),
            ("18446744073709551615 < 18446744073709551616.0", json!(true)),
            ("-1 < 18446744073709551615", json!(true)),
            ("last.score > last.bytes_out", json!(true)),
            ("last.score in [1, 5]", json!(true)),
            ("last.score in [1, 5.5]", json!(false)),
            ("last.user_id in prev.map(p, p.user_id)", json!(true)),
            ("['utm' in last.params, 'x' in last.params]", json!([true, false])),
            ("[1 in last.codes, 2 in last.codes]", json!([true, false])),
            ("last.ts in records.map(r, r.ts)", json!(true)),
        ],
    );
    table(
        &amounts(&[f64::NAN]),
        &[
            ("[last.amount < 1, last.amount > 1, last.amount <= 1]", json!([false, false, false])),
            ("[last.amount == last.amount, last.amount != last.amount]", json!([false, true])),
            ("last.amount in [last.amount]", json!(false)),
        ],
    );
}

/// §7.3 時間與時區。
#[test]
fn time_zones() {
    table(
        &events(),
        &[
            ("now() == now() && now() == records.map(r, now()).last()", json!(true)),
            ("now()", json!("2026-03-01T12:00:00Z")),
            ("date(now())", json!("2026-03-01T00:00:00Z")),
            ("date(last.ts) == date(now())", json!(true)),
            ("records.count(r, r.ts >= date(now()))", json!(3)),
            ("hour(now(), 'Asia/Taipei')", json!(20)),
        ],
    );
    let taipei = options().tz_name("Asia/Taipei").unwrap();
    table_with(
        &taipei,
        &events(),
        &[
            ("date(now())", json!("2026-02-28T16:00:00Z")),
            ("[hour(now()), hour(now(), 'UTC')]", json!([20, 12])),
        ],
    );
    // 紐約在 2026-03-08 進入夏令時間，固定長度的 7d 會差一小時
    let new_york = options().now("2026-03-10T12:00:00Z".parse().unwrap());
    let new_york = new_york.tz_name("America/New_York").unwrap();
    table_with(
        &new_york,
        &events(),
        &[
            ("format(date(now()), '%F %R')", json!("2026-03-10 00:00")),
            ("format(date(now()) - 7d, '%F %R')", json!("2026-03-02 23:00")),
            ("format(date_add(date(now()), -7, 'day'), '%F %R')", json!("2026-03-03 00:00")),
        ],
    );
}

/// §8 表格的每一列，直接形式與 lambda 形式。
#[test]
fn collections() {
    table(
        &events(),
        &[
            ("[records.count(), prev.count(), [1, 2].count()]", json!([3, 2, 2])),
            ("records.count(r, r.user_id == 'a')", json!(2)),
            ("[records.any(r, r.score == 5), prev.any(p, p.score == 5)]", json!([true, false])),
            ("[records.all(r, r.score < 9), records.all(r, r.score > 0)]", json!([true, false])),
            ("records.filter(r, r.user_id == 'a').map(r, r.score)", json!([1, 5])),
            ("records.map(r, r.type)", json!(["LOGIN_FAIL", "LOGIN_OK", "EXPORT"])),
            ("[records.first().score, records.last().score]", json!([1, 5])),
            ("[prev.last().user_id, ['x', 'y'].first()]", json!(["b", "x"])),
            ("[1, 2, 3].sum()", json!(6)),
            ("[1.5, 2].sum()", json!(3.5)),
            ("records.sum(r, r.score)", json!(6)),
            ("records.sum(r, r.bytes_out)", json!(10)),
            ("records.sum(r, r.elapsed)", json!("PT30S")),
            ("[1, 2].avg()", json!(1.5)),
            ("records.avg(r, r.score)", json!(2.0)),
            ("records.avg(r, r.elapsed)", json!("PT10S")),
            ("[[3, 1, 2].min(), [3, 1, 2].max()]", json!([1, 3])),
            ("[records.min(r, r.score), records.max(r, r.score)]", json!([0, 5])),
            ("[records.min(r, r.user_id), records.max(r, r.user_id)]", json!(["a", "b"])),
            ("records.max(r, r.ts)", json!("2026-03-01T11:30:00Z")),
            ("records.max(r, r.elapsed)", json!("PT20S")),
            ("['b', 'a', 'b'].unique()", json!(["b", "a"])),
            ("records.unique(r, r.company_id)", json!(["c1", "c2"])),
            ("records.unique(r, r.type).count()", json!(3)),
            ("[1, 2, 3].tail(2)", json!([2, 3])),
            ("records.tail(2).map(r, r.user_id)", json!(["b", "a"])),
            ("[records.tail(9).count(), records.tail(0).count()]", json!([3, 0])),
            // 三筆在 10:00、11:00、11:30；剛好相差 30 分鐘也算在 30 分鐘內
            ("records.busiest(r, r.ts, 30m).map(r, r.score)", json!([0, 5])),
            ("records.busiest(r, r.ts, 90m).count()", json!(3)),
            // 一樣多時取最早的一段
            ("records.busiest(r, r.ts, 1h).map(r, r.score)", json!([1, 0])),
            ("records.busiest(r, r.ts, 29m).map(r, r.score)", json!([1])),
            ("records.busiest(r, r.ts, 0s).count()", json!(1)),
            ("[now(), now() + 1s, now(), now() + 1s].busiest(0s)", json!([NOON, NOON])),
            // 依時間找，但結果維持原本的順序
            (
                "[now(), now() - 5h, now() + 9m, now() - 9m].busiest(10m).map(t, t - now())",
                json!(["PT0S", "-PT9M"]),
            ),
            (
                "[now() + 9m, now() - 5h, now(), now() - 1m].busiest(10m).map(t, t - now())",
                json!(["PT9M", "PT0S", "-PT1M"]),
            ),
            // 次數多的在前，次數相同時先出現的在前
            ("['c', 'b', 'a', 'b', 'a'].top(2)", json!(["b", "a"])),
            ("['c', 'b', 'a', 'b', 'a'].top(9)", json!(["b", "a", "c"])),
            ("records.top(r, r.user_id, 1)", json!(["a"])),
            ("[[7, 8][0], [7, 8][1]]", json!([7, 8])),
            // 執行期才算出的負數
            ("records.top(r, r.user_id, 0 - last.score)", json!([])),
            ("records.tail(0 - last.score).count()", json!(0)),
            ("records.busiest(r, r.ts, last.ts - now()).count()", json!(0)),
            ("[1, 2][0 - last.score]", json!(0)),
            // 內層看得到外層的參數
            (
                "records.count(r, prev.any(p, p.user_id == r.user_id && p.score < r.score))",
                json!(1),
            ),
            // 找到答案就停，不會碰到後面的錯誤
            ("records.any(r, 1 / r.score == 1)", json!(true)),
            ("records.all(r, 1 / r.score > 1)", json!(false)),
            ("records.count(r, 1 / r.score == 1)", error("division_by_zero")),
            (
                "records.busiest(r, from_seconds(int(1 / r.score)), 1h).count()",
                error("division_by_zero"),
            ),
            // 總和最後才檢查範圍，與順序無關
            ("[9223372036854775807, 1, -1].sum()", json!(i64::MAX)),
            ("[9223372036854775807, 1].sum()", error("overflow")),
            ("[1e308, 1e308].sum()", error("non_finite")),
            // 「最後三筆都…」要連個數一起檢查
            ("records.tail(3).count() == 3 && records.tail(3).all(r, r.score > 0)", json!(false)),
        ],
    );
    // NaN、-0.0 的處理
    table(
        &amounts(&[0.0, f64::NAN, -0.0, 2.0, f64::NAN]),
        &[
            ("[records.min(r, r.amount) == 0, records.max(r, r.amount) == 2]", json!([true, true])),
            ("records.unique(r, r.amount).count()", json!(3)),
            ("records.top(r, r.amount, 1)", json!([0.0])),
            ("records.filter(r, r.amount != r.amount).max(r, r.amount)", json!(0.0)),
        ],
    );
}

/// §8 表格的「空集合」欄。
#[test]
fn empty_collections() {
    table(
        &alone(),
        &[
            ("[prev.count(), prev.count(p, true)]", json!([0, 0])),
            ("prev.any(p, true)", json!(false)),
            ("prev.all(p, false)", json!(true)),
            ("prev.filter(p, true).count()", json!(0)),
            ("prev.map(p, p.score)", json!([])),
            ("[prev.first().score, prev.last().score]", json!([0, 0])),
            ("prev.first().type", json!("EVENT_TYPE_UNSPECIFIED")),
            ("prev.sum(p, p.score)", json!(0)),
            ("prev.sum(p, p.elapsed)", json!("PT0S")),
            ("prev.avg(p, p.score)", json!(0.0)),
            ("prev.avg(p, p.elapsed)", json!("PT0S")),
            ("[prev.min(p, p.score), prev.max(p, p.score)]", json!([0, 0])),
            ("prev.min(p, p.ts)", json!(EPOCH)),
            ("prev.max(p, p.user_id)", json!("")),
            ("prev.unique(p, p.user_id)", json!([])),
            ("prev.tail(3).count()", json!(0)),
            ("prev.busiest(p, p.ts, 1h).count()", json!(0)),
            ("prev.top(p, p.user_id, 3)", json!([])),
        ],
    );
}

/// `filter`、`first`、`last`、`tail`、`busiest` 與索引保留 record 在 batch 的位置。
#[test]
fn evidence_keeps_indexes() {
    let sources = [
        ("last", json!([2])),
        ("records", json!([0, 1, 2])),
        ("prev", json!([0, 1])),
        ("prev.filter(p, p.user_id == 'b')", json!([1])),
        ("records.first()", json!([0])),
        ("prev.last()", json!([1])),
        ("records.tail(2)", json!([1, 2])),
        ("records.busiest(r, r.ts, 30m)", json!([1, 2])),
        ("prev[1]", json!([1])),
        ("prev[5]", json!([])),
        ("[last, prev[0], last]", json!([0, 2])),
        ("true ? prev : records", json!([0, 1])),
    ];
    let env = Env::builder().schema(schema()).build().unwrap();
    let rule = |(source, _): &(&str, Json)| json!({ "id": source, "message": "acme.AuditEvent", "when": "true", "evidence": source });
    let engine = Engine::new(env, rules(sources.iter().map(rule).collect())).unwrap();
    let result = engine.eval(&events(), &options()).unwrap();
    assert_eq!(result.hits.len(), sources.len());
    for (hit, (source, expected)) in result.hits.iter().zip(&sources) {
        assert_eq!(json!(hit.evidence), *expected, "{source}");
    }
}

/// §9.1 字串。
#[test]
fn strings() {
    table(
        &events(),
        &[
            (
                "[contains('abc', 'bc'), contains('abc', 'B'), contains('', '')]",
                json!([true, false, true]),
            ),
            ("[starts_with('abc', 'ab'), starts_with('abc', 'b')]", json!([true, false])),
            ("[ends_with('abc', 'bc'), ends_with('abc', 'b')]", json!([true, false])),
            ("[lower('ÀB中'), upper('straße')]", json!(["àb中", "STRASSE"])),
            ("trim(\"\\u{3000} a b\\n\")", json!("a b")),
            ("replace('a.b.c', '.', '-')", json!("a-b-c")),
            ("replace('aaa', 'aa', 'b')", json!("ba")),
            ("split('a,,b,', ',')", json!(["a", "", "b", ""])),
            ("split('', ',')", json!([""])),
            ("concat('a', 'b', last.user_id)", json!("aba")),
            ("[substring('héllo', 1), substring('héllo', 1, 2)]", json!(["éllo", "él"])),
            ("[substring('abc', -2), substring('abc', -9, 2)]", json!(["bc", "ab"])),
            (
                "[substring('abc', 9), substring('abc', 1, 9), substring('abc', 1, -1)]",
                json!(["", "bc", ""]),
            ),
            (
                "[length('中文'), length(last.params), length([1]), length(records)]",
                json!([2, 2, 1, 3]),
            ),
            (
                "[matches('order-12', r'\\d+'), matches('order-12', r'^\\d+$')]",
                json!([true, false]),
            ),
            // 函數與方法是同一件事
            ("last.user_id.upper() == upper(last.user_id)", json!(true)),
            ("'a-b'.split('-').map(s, s.upper())", json!(["A", "B"])),
            ("split('a', last.note)", function("separator is empty")),
            ("replace('a', last.note, 'x')", function("text to replace is empty")),
        ],
    );
    let bytes = types(r#"{"vBytes": "AAH/"}"#);
    table(&bytes, &[("length(last.v_bytes)", json!(3))]);
}

/// §9.2 日期時間。
#[test]
fn dates() {
    table(
        &events(),
        &[
            ("timestamp('2026-03-01T08:00:00+08:00')", json!("2026-03-01T00:00:00Z")),
            ("timestamp(last.note)", conversion("string is not a valid RFC 3339 timestamp")),
            (
                "[from_seconds(-1), from_millis(1500)]",
                json!(["1969-12-31T23:59:59Z", "1970-01-01T00:00:01.5Z"]),
            ),
            ("[to_millis(from_millis(-1500)), to_millis(from_seconds(2))]", json!([-1500, 2000])),
            (
                "[date(last.ts), date(last.ts, 'Asia/Taipei')]",
                json!(["2026-03-01T00:00:00Z", "2026-02-28T16:00:00Z"]),
            ),
            (
                "[year(last.ts), month(last.ts), day(last.ts), hour(last.ts)]",
                json!([2026, 3, 1, 11]),
            ),
            ("[year(last.ts, 'Asia/Taipei'), month(last.ts, 'Asia/Taipei')]", json!([2026, 3])),
            (
                "[day(last.ts, 'Pacific/Honolulu'), hour(last.ts, 'Pacific/Honolulu')]",
                json!([1, 1]),
            ),
            // 1 是週一，7 是週日
            ("weekday(last.ts)", json!(7)),
            ("[weekday(last.ts + 1d), weekday(last.ts - 1d)]", json!([1, 6])),
            ("[weekday(last.ts + 13h), weekday(last.ts, 'Pacific/Kiritimati')]", json!([1, 1])),
            (
                "date_add(timestamp('2026-01-31T10:00:00Z'), 1, 'month')",
                json!("2026-02-28T10:00:00Z"),
            ),
            (
                "date_add(timestamp('2024-02-29T00:00:00Z'), -1, 'year')",
                json!("2023-02-28T00:00:00Z"),
            ),
            (
                "[date_add(now(), 1, 'second'), date_add(now(), 1, 'minute')]",
                json!(["2026-03-01T12:00:01Z", "2026-03-01T12:01:00Z"]),
            ),
            (
                "[date_add(now(), 1, 'hour'), date_add(now(), 1, 'day')]",
                json!(["2026-03-01T13:00:00Z", "2026-03-02T12:00:00Z"]),
            ),
            (
                "[date_add(now(), 1, 'week'), date_add(now(), 1, 'year')]",
                json!(["2026-03-08T12:00:00Z", "2027-03-01T12:00:00Z"]),
            ),
            // 往零捨去
            (
                "[date_diff(now(), now() - 47h, 'day'), date_diff(now() - 47h, now(), 'day')]",
                json!([1, -1]),
            ),
            (
                "[date_diff(now(), now() - 90m, 'hour'), date_diff(now(), now() - 90m, 'minute')]",
                json!([1, 90]),
            ),
            (
                "[date_diff(now(), now() - 90m, 'second'), date_diff(now(), now() - 15d, 'week')]",
                json!([5400, 2]),
            ),
            ("date_diff(now(), timestamp('2025-12-02T00:00:00Z'), 'month')", json!(2)),
            ("date_diff(now(), timestamp('2025-03-01T12:00:00Z'), 'year')", json!(1)),
            // 滿幾天，不是跨了幾個日期
            ("date_diff(now(), timestamp('2026-02-28T23:00:00Z'), 'day')", json!(0)),
            ("date_diff(date(now()), date(timestamp('2026-02-28T23:00:00Z')), 'day')", json!(1)),
            ("format(last.ts, '%Y-%m-%d %H:%M')", json!("2026-03-01 11:30")),
            ("format(last.ts, '%F %R', 'Asia/Taipei')", json!("2026-03-01 19:30")),
            ("[total_seconds(90m), total_seconds(-500ms)]", json!([5400.0, -0.5])),
            ("hour(last.ts, last.company_id)", function("unknown time zone")),
            ("date_add(now(), 99999, 'year')", error("overflow")),
        ],
    );
}

/// §9.3 分級。
#[test]
fn buckets() {
    let label = |value: &str| format!("bucket({value}, [100, 500], ['low', 'mid', 'high'])");
    let sources: Vec<_> = ["99.99", "100", "499", "500", "last.score"].map(label).into();
    let expected = ["low", "mid", "mid", "high", "low"];
    let cases: Vec<_> = sources
        .iter()
        .zip(expected)
        .map(|(source, label)| (source.as_str(), json!(label)))
        .collect();
    table(&events(), &cases);
    table(
        &amounts(&[f64::NAN]),
        &[("bucket(last.amount, [1], ['a', 'b'])", function("value is not a number"))],
    );
}

/// §9.4 數學。
#[test]
fn math() {
    table(
        &events(),
        &[
            ("[abs(-3), abs(last.score)]", json!([3, 5])),
            ("[abs(-1.5), abs(last.elapsed - 1m) == 40s ? 1.0 : 0.0]", json!([1.5, 1.0])),
            ("abs(-9223372036854775808)", error("overflow")),
            // .5 遠離零
            ("[round(2.5), round(-2.5), round(2.4)]", json!([3.0, -3.0, 2.0])),
            ("[round(1.005, 2), round(1.25, 1), round(1.5, 0)]", json!([1.0, 1.3, 2.0])),
            ("[ceil(1.2), ceil(-1.2), floor(1.8), floor(-1.2)]", json!([2.0, -1.0, 1.0, -2.0])),
            ("[sqrt(9), pow(2, 10), exp(0)]", json!([3.0, 1024.0, 1.0])),
            ("[log(1), log(8, 2), log(1000, 10)]", json!([0.0, 3.0, 3.0])),
            ("sqrt(-1)", error("non_finite")),
            ("log(0)", error("non_finite")),
            ("exp(1000)", error("non_finite")),
            ("pow(10, 400)", error("non_finite")),
        ],
    );
}

/// §9.4 轉型。
#[test]
fn conversions() {
    let number = |target: &str| conversion(&format!("string is not a valid {target}"));
    table(
        &events(),
        &[
            (
                "[int(2.9), int(-2.9), int('-7'), int(true), int(last.type)]",
                json!([2, -2, -7, 1, 3]),
            ),
            ("int(last.bytes_out) - 5", json!(-2)),
            ("[float(3), float('1.5'), float(last.bytes_out)]", json!([3.0, 1.5, 3.0])),
            (
                "[string(1), string(1.5), string(2.0), string(true)]",
                json!(["1", "1.5", "2", "true"]),
            ),
            ("[string(last.type), string(last.ts)]", json!(["EXPORT", "2026-03-01T11:30:00Z"])),
            ("[string(90m), string('x')]", json!(["PT1H30M", "x"])),
            ("[bool('true'), bool('false'), bool(true)]", json!([true, false, true])),
            ("int('')", number("int")),
            ("int(' 1')", number("int")),
            ("float('abc')", number("float")),
            ("bool('yes')", number("bool")),
            ("int(last.params['n'])", json!(12)),
            ("has(last.params['x']) ? int(last.params['x']) : 0", json!(0)),
        ],
    );
    for source in ["int(1e19)", "int(18446744073709551615)", "float('inf')", "bool('TRUE')"] {
        let result = run(&events(), &options(), &[source]).remove(0);
        assert!(result["error"]["conversion"].is_string(), "{source}: {result}");
    }
    let unknown = types(r#"{"vColor": 99, "vBytes": "5Lit"}"#);
    table(&unknown, &[("[string(last.v_color), string(last.v_bytes)]", json!(["99", "中"]))]);
    let result =
        run(&types(r#"{"vBytes": "/w=="}"#), &options(), &["string(last.v_bytes)"]).remove(0);
    assert!(result["error"]["conversion"].is_string(), "{result}");
}

/// 附錄 A：filter-dsl 的函數、對應寫法、預期結果。
fn migration() -> Vec<(&'static str, &'static str, Json)> {
    vec![
        ("AND", "last.score > 1 && last.score < 9", json!(true)),
        ("OR", "last.score > 9 || last.user_id == 'a'", json!(true)),
        ("NOT", "!(last.score > 9)", json!(true)),
        ("EQ NEQ", "[last.score == 5, last.score != 5]", json!([true, false])),
        ("GT GTE LT LTE", "[5 > 4, 5 >= 5, 5 < 4, 5 <= 5]", json!([true, true, false, true])),
        ("ADD SUBTRACT MULTIPLY", "[1 + 2, 1 - 2, 2 * 3]", json!([3, -1, 6])),
        ("DIVIDE", "last.score / 2", json!(2.5)),
        ("MOD", "last.score % 2", json!(1)),
        ("EVENT PROFILE VISIT", "last.type", json!("EXPORT")),
        ("PARAM", "last.params['utm']", json!("ads")),
        ("COUNT", "records.count(r, r.user_id == 'a')", json!(2)),
        ("SUM AVG", "records.sum(r, r.score) / 3 == records.avg(r, r.score)", json!(true)),
        ("MIN MAX", "[records.min(r, r.score), records.max(r, r.score)]", json!([0, 5])),
        ("IF WHERE", "records.filter(r, r.score > 0).map(r, r.score)", json!([1, 5])),
        ("BY", "records.unique(r, r.user_id)", json!(["a", "b"])),
        ("UNIQUE", "records.map(r, r.user_id).unique()", json!(["a", "b"])),
        ("TOP", "records.top(r, r.user_id, 1)", json!(["a"])),
        ("NOW", "now()", json!("2026-03-01T12:00:00Z")),
        ("WEEKDAY", "weekday(last.ts)", json!(7)),
        (
            "YEAR MONTH DAY_OF_MONTH",
            "[year(last.ts), month(last.ts), day(last.ts)]",
            json!([2026, 3, 1]),
        ),
        ("ACTION_TIME", "last.ts", json!("2026-03-01T11:30:00Z")),
        ("DATE_FORMAT", "format(last.ts, '%Y-%m-%d')", json!("2026-03-01")),
        ("DATE_DIFF", "date_diff(now(), last.ts - 3d, 'day')", json!(3)),
        ("IN_RECENT_DAYS FROM TO", "records.count(r, r.ts >= now() - 30d)", json!(3)),
        (
            "IS_RECURRING",
            "records.count(r, r.type == 'LOGIN_FAIL' && r.ts >= now() - 90d) >= 3",
            json!(false),
        ),
        ("REGEX_MATCH", "[matches('caat', '^a+$'), matches('caat', 'a+')]", json!([false, true])),
        ("CONTAINS", "contains('abc', 'b')", json!(true)),
        (
            "STARTS_WITH ENDS_WITH",
            "['ab'.starts_with('a'), 'ab'.ends_with('a')]",
            json!([true, false]),
        ),
        ("UPPER LOWER TRIM", "[upper('a'), lower('A'), trim(' a ')]", json!(["A", "a", "a"])),
        ("REPLACE", "replace('a-b', '-', '')", json!("ab")),
        ("SPLIT", "split('a,b', ',')", json!(["a", "b"])),
        ("SUBSTRING LENGTH", "substring('hello', 1, 3) + string(length('hello'))", json!("ell5")),
        ("CONCAT", "concat('a', 'b')", json!("ab")),
        ("ABS ROUND", "[abs(-1.5), round(1.6)]", json!([1.5, 2.0])),
        ("CEIL FLOOR", "[ceil(1.2), floor(1.2)]", json!([2.0, 1.0])),
        ("POW SQRT LOG EXP", "[pow(2, 3), sqrt(4), log(1), exp(0)]", json!([8.0, 2.0, 0.0, 1.0])),
        ("TO_NUMBER", "[float(int('12')), float('1.5')]", json!([12.0, 1.5])),
        ("TO_STRING", "string(12)", json!("12")),
        ("TO_BOOLEAN", "bool('true')", json!(true)),
        ("BUCKET", "bucket(last.score, [1, 9], ['low', 'mid', 'high'])", json!("mid")),
    ]
}

/// 內建函數沒有的，要寫自訂函數。
const NOT_BUILT_IN: [&str; 2] = ["CONVERT_UNIT", "REVERSE"];

#[test]
fn migration_table() {
    let cases = migration();
    let table_cases: Vec<_> =
        cases.iter().map(|(_, source, expected)| (*source, expected.clone())).collect();
    table(&events(), &table_cases);

    // 文件列出的每個 filter-dsl 函數都要有範例，反過來也一樣
    let design = include_str!("../docs/DESIGN.md");
    let start = design.find("## 附錄 A").unwrap();
    let appendix = &design[start..start + design[start..].find("## 附錄 B").unwrap()];
    let mut documented: Vec<&str> = appendix
        .lines()
        .filter_map(|line| line.strip_prefix("| ")?.split(" | ").next())
        .flat_map(|cell| cell.split('`').skip(1).step_by(2))
        .flat_map(|code| code.split(['(', ' ']).next())
        .filter(|name| name.chars().all(|c| c.is_ascii_uppercase() || c == '_'))
        .collect();
    let mut covered: Vec<&str> = cases.iter().flat_map(|(names, ..)| names.split(' ')).collect();
    covered.extend(NOT_BUILT_IN);
    documented.sort_unstable();
    documented.dedup();
    covered.sort_unstable();
    assert_eq!(covered, documented);
}
