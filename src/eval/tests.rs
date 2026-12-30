use std::time::{Duration, Instant};

use jiff::SignedDuration;

use super::{rule::eval_rule, *};
use crate::{
    check::rule::compile_rules,
    env::Env,
    error::{RuleError, Section},
    eval::rule::Hit,
    functions::testing::{Broken, Pick, Spread},
    record::testing::{TestRecord, TestValue, test_schema},
    rule::Rule,
};

const NOW: &str = "2026-03-01T12:00:00Z";

fn env(limits: Limits) -> Env {
    Env::builder()
        .schema(test_schema().clone())
        .function(Pick)
        .function(Broken)
        .aggregate(Spread)
        .limits(limits)
        .build()
        .unwrap()
}

/// 對 batch 執行規則，回傳適用於該型別的每條規則的結果。
fn run_rules(
    rules: &[Rule],
    batch: &[&dyn Record],
    limits: &Limits,
) -> Vec<Result<Option<Hit>, Box<RuleError>>> {
    let compiled =
        compile_rules(&env(limits.clone()), rules).unwrap_or_else(|errors| panic!("{errors}"));
    let now = NOW.parse().unwrap();
    let input = Input { batch, now, tz: &TimeZone::UTC, limits };
    let applies = |rule: &&CompiledRule| batch[0].is_type(&rule.message);
    compiled.iter().filter(applies).map(|rule| eval_rule(rule, input)).collect()
}

fn run_rule(json: serde_json::Value, batch: &[TestRecord]) -> Result<Option<Hit>, Box<RuleError>> {
    let rule = serde_json::from_value(json).unwrap();
    let batch: Vec<&dyn Record> = batch.iter().map(|record| record as &dyn Record).collect();
    run_rules(&[rule], &batch, &Limits::default()).remove(0)
}

/// 把運算式放在 `emit` 求值，回傳 JSON 或錯誤。
pub(crate) fn evaluate(
    source: &str,
    batch: &[TestRecord],
    limits: &Limits,
) -> Result<String, RuleErrorKind> {
    let rule = Rule {
        id: "r".into(),
        when: "true".into(),
        emit: [("x".to_owned(), source.to_owned())].into(),
        ..Rule::default()
    };
    let batch: Vec<&dyn Record> = batch.iter().map(|record| record as &dyn Record).collect();
    let result = run_rules(&[rule], &batch, limits).remove(0);
    result.map(|hit| serde_json::to_string(&hit.unwrap().emit["x"]).unwrap()).map_err(|e| e.kind)
}

fn event() -> TestRecord {
    TestRecord::new("acme.AuditEvent")
}

/// 三筆：score 1、未設定、5；user a、b、a。
fn batch() -> Vec<TestRecord> {
    vec![
        event()
            .with("user_id", "a")
            .with("score", 1)
            .with("type", "LOGIN_FAIL")
            .with("elapsed", SignedDuration::from_secs(10))
            .with("bytes_out", 7_u64),
        event().with("user_id", "b").with("type", "LOGIN_OK"),
        event()
            .with("user_id", "a")
            .with("score", 5)
            .with("type", "EXPORT")
            .with("ts", "2026-03-01T11:30:00Z")
            .with("elapsed", SignedDuration::from_secs(20))
            .with("bytes_out", 3_u64)
            .with("geo", TestRecord::new("acme.Geo").with("country", "TW"))
            .with("params", [("utm", "ads")])
            .with("codes", [(1, "one")]),
    ]
}

#[track_caller]
fn table(cases: &[(&str, &str)]) {
    for (source, expected) in cases {
        let actual = evaluate(source, &batch(), &Limits::default());
        assert_eq!(actual.as_deref(), Ok(*expected), "{source}");
    }
}

#[track_caller]
fn fails(cases: &[(&str, RuleErrorKind)]) {
    for (source, expected) in cases {
        let actual = evaluate(source, &batch(), &Limits::default());
        assert_eq!(actual.as_ref(), Err(expected), "{source}");
    }
}

#[test]
fn arithmetic() {
    table(&[
        ("1 + 2 * 3", "7"),
        ("7 / 2", "3.5"),
        ("-7 % 3", "-1"),
        ("7 % -3", "1"),
        ("-9223372036854775808 % -1", "0"),
        ("last.bytes_out + 1", "4"),
        ("last.bytes_out - 10", "-7"),
        ("last.bytes_out + 0.5", "3.5"),
        ("-last.bytes_out", "-3"),
        ("\"a\" + \"中\"", "\"a中\""),
        ("now() - 1h", "\"2026-03-01T11:00:00Z\""),
        ("now() - last.ts", "\"PT30M\""),
        ("1h - 90m", "\"-PT30M\""),
        ("-1h", "\"-PT1H\""),
    ]);
    fails(&[
        ("1 / 0", RuleErrorKind::DivisionByZero),
        ("last.score / 0.0", RuleErrorKind::DivisionByZero),
        ("last.score % 0", RuleErrorKind::DivisionByZero),
        ("last.bytes_out % 0", RuleErrorKind::DivisionByZero),
        ("9223372036854775807 + 1", RuleErrorKind::Overflow),
        ("18446744073709551615 + last.bytes_out", RuleErrorKind::Overflow),
        ("18446744073709551615 - last.bytes_out", RuleErrorKind::Overflow),
        ("-(-9223372036854775808)", RuleErrorKind::Overflow),
        ("1e308 * 10", RuleErrorKind::NonFinite),
        ("now() + 15000000w", RuleErrorKind::Overflow),
    ]);
}

#[test]
fn comparisons() {
    table(&[
        ("9007199254740993 > 9007199254740992.0", "true"),
        ("-1 < 18446744073709551615", "true"),
        ("last.score == 5.0", "true"),
        ("\"Z\" < \"a\"", "true"),
        ("last.type == \"EXPORT\"", "true"),
        ("last.type in [\"LOGIN_OK\", \"LOGIN_FAIL\"]", "false"),
        ("last.score in [1, 5.0]", "true"),
        ("last.score in []", "false"),
        ("last.user_id in prev.map(p, p.user_id)", "true"),
        ("\"utm\" in last.params", "true"),
        ("2 in last.codes", "false"),
        ("last.elapsed > 15s", "true"),
    ]);
    let nan = [TestRecord::new("acme.Order").with("amount", f64::NAN)];
    for (source, expected) in [
        ("last.amount == last.amount", "false"),
        ("last.amount != last.amount", "true"),
        ("last.amount < 1 || last.amount >= 1", "false"),
        ("records.unique(r, r.amount).count()", "1"),
        ("records.min(r, r.amount)", "0.0"),
    ] {
        assert_eq!(evaluate(source, &nan, &Limits::default()).unwrap(), expected, "{source}");
    }
}

#[test]
fn short_circuit() {
    table(&[
        ("false && 1 / 0 > 0", "false"),
        ("true || 1 / 0 > 0", "true"),
        ("true ? 1 : 1 % 0", "1"),
        ("records.any(r, r.score == 1 || 1 / r.score > 9)", "true"),
    ]);
    fails(&[("1 / 0 > 0 || true", RuleErrorKind::DivisionByZero)]);
}

#[test]
fn defaults_and_has() {
    table(&[
        ("last.note", "\"\""),
        // 未設定的 score 讀成 0，所以會成立
        ("prev[1].score < 1", "true"),
        ("last.params[\"nope\"]", "\"\""),
        ("last.codes[1] + last.codes[2]", "\"one\""),
        ("prev[1].score", "0"),
        ("prev[9].geo.country", "\"\""),
        ("prev[last.score - 9].user_id", "\"\""),
        ("prev[1].type", "\"LOGIN_OK\""),
        ("prev[9].type", "\"EVENT_TYPE_UNSPECIFIED\""),
        ("[has(last.score), has(prev[1].score), has(prev[9].score)]", "[true,false,false]"),
        ("[has(last.geo), has(last.geo.city), has(prev[0].geo.city)]", "[true,false,false]"),
        ("[has(last.params[\"utm\"]), has(last.params[\"x\"])]", "[true,false]"),
        ("[has(prev[1]), has(prev[2]), has(prev[-0])]", "[true,false,true]"),
        // 其他型別才有的欄位
        ("last.amount + 1", "1.0"),
        ("[has(last.amount), has(last.items)]", "[false,false]"),
        ("last.items.count()", "0"),
    ]);
}

#[test]
fn collections() {
    table(&[
        ("records.count()", "3"),
        ("prev.count(p, p.score > 0)", "1"),
        ("records.any(r, r.score == 5)", "true"),
        ("records.all(r, r.user_id != \"\")", "true"),
        ("records.filter(r, r.user_id == \"a\").map(r, r.score)", "[1,5]"),
        ("records.map(r, r.type)", "[\"LOGIN_FAIL\",\"LOGIN_OK\",\"EXPORT\"]"),
        ("[records.first().score, records.last().score]", "[1,5]"),
        ("records.sum(r, r.score)", "6"),
        ("records.sum(r, r.bytes_out)", "10"),
        ("records.sum(r, r.elapsed)", "\"PT30S\""),
        ("[1.5, 2].sum()", "3.5"),
        ("records.avg(r, r.score)", "2.0"),
        ("records.avg(r, r.elapsed)", "\"PT10S\""),
        ("[records.min(r, r.score), records.max(r, r.score)]", "[0,5]"),
        ("records.max(r, r.user_id)", "\"b\""),
        ("records.unique(r, r.user_id)", "[\"a\",\"b\"]"),
        ("[0.0, -0.0, 1].unique().count()", "2"),
        ("[\"b\", \"a\", \"c\", \"a\"].top(2)", "[\"a\",\"b\"]"),
        ("records.top(r, r.user_id, 1)", "[\"a\"]"),
        ("records.top(r, r.user_id, last.score - 9)", "[]"),
        ("[9223372036854775807, 1, -1].sum()", "9223372036854775807"),
        ("records.map(r, r.score).max()", "5"),
        ("records.tail(2).map(r, r.score)", "[0,5]"),
        ("records.tail(99).count()", "3"),
        ("records.tail(0).count()", "0"),
        ("records.tail(last.score - 9).count()", "0"),
        ("[1, 2, 3].tail(9223372036854775807)", "[1,2,3]"),
        // 前兩筆沒有 ts，都讀成 1970 年
        ("records.busiest(r, r.ts, 1h).map(r, r.score)", "[1,0]"),
        ("records.filter(r, has(r.ts)).busiest(r, r.ts, 1h).map(r, r.score)", "[5]"),
        // 內層 lambda 用到外層參數
        ("records.count(r, prev.any(p, p.user_id == r.user_id && p.score < r.score))", "1"),
        ("records.spread(r, r.score)", "5.0"),
        ("records.spread(r, r.score, 2)", "10.0"),
        ("[1.5, 4].spread()", "2.5"),
        ("records.map(r, r.score).spread(3)", "15.0"),
    ]);
    fails(&[
        ("[9223372036854775807, 1].sum()", RuleErrorKind::Overflow),
        ("[1e308, 1e308].sum()", RuleErrorKind::NonFinite),
        ("records.spread(r, 1 / r.score)", RuleErrorKind::DivisionByZero),
    ]);
}

#[test]
fn empty_collections() {
    let one = [event().with("score", 5)];
    for (source, expected) in [
        ("prev.count()", "0"),
        ("prev.count(p, true)", "0"),
        ("prev.any(p, true)", "false"),
        ("prev.all(p, false)", "true"),
        ("prev.filter(p, true).count()", "0"),
        ("prev.map(p, p.score)", "[]"),
        ("prev.first().score", "0"),
        ("prev.last().type", "\"EVENT_TYPE_UNSPECIFIED\""),
        ("prev.sum(p, p.score)", "0"),
        ("prev.sum(p, p.elapsed)", "\"PT0S\""),
        ("prev.avg(p, p.score)", "0.0"),
        ("prev.avg(p, p.elapsed)", "\"PT0S\""),
        ("prev.min(p, p.ts)", "\"1970-01-01T00:00:00Z\""),
        ("prev.max(p, p.user_id)", "\"\""),
        ("prev.unique(p, p.score)", "[]"),
        ("prev.top(p, p.score, 3)", "[]"),
        ("prev.spread(p, p.score)", "0.0"),
        ("prev.tail(3).count()", "0"),
        ("prev.busiest(p, p.ts, 1h).count()", "0"),
        ("records.count()", "1"),
    ] {
        assert_eq!(evaluate(source, &one, &Limits::default()).unwrap(), expected, "{source}");
    }
}

#[test]
fn conversions() {
    table(&[
        (
            "[int(-2.9), int(\"-7\"), int(last.type), int(true), int(last.bytes_out)]",
            "[-2,-7,3,1,3]",
        ),
        ("float(\"1.5\") + float(last.bytes_out)", "4.5"),
        (
            "[string(last.type), string(1.5), string(true), string(now())]",
            "[\"EXPORT\",\"1.5\",\"true\",\"2026-03-01T12:00:00Z\"]",
        ),
        ("[bool(\"true\"), bool(\"false\")]", "[true,false]"),
        ("[length(\"中文\"), last.params.length(), records.length()]", "[2,1,3]"),
    ]);
    for source in [
        "int(\"x\")",
        "int(1e19)",
        "int(9223372036854775808.0)",
        "int(18446744073709551615)",
        "float(\"abc\")",
        "float(\"inf\")",
        "bool(\"yes\")",
    ] {
        let error = evaluate(source, &batch(), &Limits::default()).unwrap_err();
        assert!(matches!(error, RuleErrorKind::Conversion(_)), "{source}: {error}");
    }
    table(&[("int(-9223372036854775808.0)", "-9223372036854775808")]);

    // schema 沒有的 enum 編號
    let unknown = [event().with_number(3, TestValue::Enum(99))];
    let run = |source| evaluate(source, &unknown, &Limits::default()).unwrap();
    assert_eq!(run("[string(last.type), string(int(last.type))]"), "[\"99\",\"99\"]");
}

#[test]
fn functions() {
    table(&[
        ("last.user_id.lower()", "\"a\""),
        ("bucket(1, [1, 5], [\"low\", \"mid\", \"high\"])", "\"mid\""),
        ("pick(last.bytes_out)", "3.0"),
    ]);
    fails(&[
        ("broken(true)", RuleErrorKind::Function("told to fail".into())),
        ("broken(false)", RuleErrorKind::Function("returned a value that is not int".into())),
    ]);
}

#[test]
fn limits() {
    let string_limit = Limits { max_string_len: 10, ..Limits::default() };
    let text = |source| evaluate(source, &batch(), &string_limit);
    assert_eq!(text("\"12345\" + \"67890\"").unwrap(), "\"1234567890\"");
    assert_eq!(text("\"12345\" + \"678901\"").unwrap_err(), RuleErrorKind::StringLimit);
    assert_eq!(text("lower(\"12345678901\")").unwrap_err(), RuleErrorKind::StringLimit);

    let many = vec![event(); 1000];
    // 步數只隨筆數等比增加
    let few_steps = Limits { max_steps: 10_000, ..Limits::default() };
    let busiest = evaluate("records.busiest(r, r.ts, 1h).count()", &many, &few_steps);
    assert_eq!(busiest.unwrap(), "1000");

    let started = Instant::now();
    let nested = "records.any(a, records.any(b, a.score + b.score > 0))";
    let error = evaluate(nested, &many, &Limits::default()).unwrap_err();
    assert_eq!(error, RuleErrorKind::StepLimit);
    assert!(started.elapsed() < Duration::from_secs(20));
}

/// 達到深度上限的運算式不可以讓 stack 溢位。
#[test]
fn deepest_expressions() {
    let deepest = |open: &str, close: &str| {
        (0..=64).rev().find_map(|n| {
            let source = format!("{}1{}", open.repeat(n), close.repeat(n));
            crate::syntax::parser::parse(&source, 65536, 64).ok().map(|_| source)
        })
    };
    for (open, close) in [("-", ""), ("pick(", ")"), ("true ? ", " : 0"), ("[", "].first()")] {
        let source = deepest(open, close).unwrap();
        evaluate(&source, &batch(), &Limits::default()).unwrap();
    }
    let mut source = "last.score > 0".to_owned();
    for depth in 0..60 {
        source = format!("prev.any(p{depth}, {source})");
    }
    assert_eq!(evaluate(&source, &batch(), &Limits::default()).unwrap(), "true");
}

#[test]
fn wrong_record_implementation_is_an_error() {
    // score 是 int，資料卻是字串
    let bad = [event().with_number(7, "oops")];
    let error = evaluate("last.score", &bad, &Limits::default()).unwrap_err();
    assert!(matches!(error, RuleErrorKind::Record(_)));
}

fn login(user: &str, company: &str, kind: &str, time: &str) -> TestRecord {
    event()
        .with("company_id", company)
        .with("user_id", user)
        .with("type", kind)
        .with("ts", format!("2026-03-01T{time}Z").as_str())
}

#[test]
fn full_example() {
    let rules: Vec<serde_json::Value> =
        serde_json::from_str(include_str!("../../tests/fixtures/rules.json")).unwrap();
    let mut batch = vec![
        login("u-42", "c-1", "LOGIN_FAIL", "11:10:00"),
        login("u-7", "c-1", "LOGIN_FAIL", "11:11:00"),
        login("u-42", "c-1", "LOGIN_FAIL", "11:12:00"),
        login("u-42", "c-1", "LOGIN_FAIL", "11:13:00"),
        login("u-42", "c-2", "LOGIN_FAIL", "11:14:00"),
        login("u-42", "c-1", "LOGIN_FAIL", "11:15:00"),
        login("u-42", "c-1", "EXPORT", "11:16:00"),
    ];
    let hit = run_rule(rules[0].clone(), &batch).unwrap().unwrap();
    assert_eq!(
        serde_json::to_value(&hit).unwrap(),
        serde_json::json!({
            "rule_id": "export-after-fails",
            "tags": ["security", "ato"],
            "key": ["c-1", "u-42"],
            "emit": {"fails": 4, "level": "low"},
            "evidence": [0, 2, 3, 5],
        })
    );
    // 少一次失敗就不命中
    batch.remove(0);
    assert!(run_rule(rules[0].clone(), &batch).unwrap().is_none());
}

#[test]
fn single_record_batch() {
    let json = serde_json::json!({
        "id": "r", "when": "prev.count() == 0 && records.count() == 1", "group_by": "msg.user_id",
    });
    let hit = run_rule(json, &[event()]).unwrap().unwrap();
    assert_eq!(hit.evidence, [0]);
    assert_eq!(hit.key, [crate::value::OwnedValue::String(String::new())]);
}

#[test]
fn grouping_is_lazy() {
    let batch = [event().with("score", 0), event().with("score", 2)];
    let rule = |when: &str| {
        serde_json::json!({
            "id": "r", "message": "acme.AuditEvent", "group_by": "10 % msg.score", "when": when,
        })
    };
    // 第一筆的 group_by 會除以零，但這條規則沒用到分組
    assert!(run_rule(rule("last.score == 2"), &batch).unwrap().is_some());
    let error = run_rule(rule("last.score == 2 && prev.count() > 0"), &batch).unwrap_err();
    assert_eq!(error.section, Section::GroupBy(0));
    assert_eq!((error.kind.clone(), error.matched), (RuleErrorKind::DivisionByZero, false));
    assert_eq!(error.to_string(), "r:group_by[0]:1:1: division by zero");
}

/// 分組在 lambda 內才第一次建立，而且 `group_by` 自己也用了 lambda。
#[test]
fn grouping_inside_lambda() {
    let order = |sku: &str| {
        TestRecord::new("acme.Order")
            .with("items", vec![TestRecord::new("acme.Item").with("sku", sku).with("qty", 2)])
    };
    let json = serde_json::json!({
        "id": "r", "message": "acme.Order", "group_by": "msg.items.map(i, i.sku).first()",
        "when": "last.items.any(x, records.count() == 2 && x.sku == \"A\" && x.qty == 2)",
    });
    let hit = run_rule(json, &[order("A"), order("B"), order("A")]).unwrap().unwrap();
    assert_eq!(hit.key, [crate::value::OwnedValue::String("A".into())]);
}

#[test]
fn errors_after_matching() {
    let json = |section: &str, value: serde_json::Value| {
        let mut rule = serde_json::json!({
            "id": "r", "message": "acme.AuditEvent", "when": "last.score == 5",
        });
        rule[section] = value;
        rule
    };
    let emit = json("emit", serde_json::json!({"ok": "1", "bad": "1 +\n  ok % 0"}));
    let error = run_rule(emit, &batch()).unwrap_err();
    assert_eq!(error.section, Section::Emit("bad".into()));
    assert_eq!((error.line, error.column, error.matched), (2, 3, true));

    let evidence = json("evidence", "prev.filter(p, 1 % p.score == 0)".into());
    let error = run_rule(evidence, &batch()).unwrap_err();
    assert_eq!((error.section.clone(), error.matched), (Section::Evidence, true));

    let error = run_rule(json("when", "1 / 0 > 0".into()), &batch()).unwrap_err();
    assert_eq!((error.section.clone(), error.matched), (Section::When, false));
}

#[test]
fn evidence_indexes() {
    let evidence = |source: &str| {
        let json = serde_json::json!({
            "id": "r", "message": "acme.AuditEvent", "when": "true", "evidence": source,
        });
        run_rule(json, &batch()).unwrap().unwrap().evidence
    };
    assert_eq!(evidence("last"), [2]);
    assert_eq!(evidence("[last, prev.first(), last]"), [0, 2]);
    assert_eq!(evidence("records"), [0, 1, 2]);
    assert_eq!(evidence("prev[1]"), [1]);
    assert_eq!(evidence("records.tail(2)"), [1, 2]);
    assert_eq!(evidence("records.busiest(r, r.ts, 1h)"), [0, 1]);
    assert_eq!(evidence("prev.filter(p, false).first()"), Vec::<usize>::new());
    assert_eq!(evidence("[]"), Vec::<usize>::new());
}

#[test]
fn definitions_are_shared() {
    let json = serde_json::json!({
        "id": "r", "message": "acme.AuditEvent", "group_by": "msg.user_id",
        "let": {"others": "prev.filter(p, p.score < last.score)", "n": "others.count()"},
        "when": "n == 1",
        // 在 lambda 內才第一次用到，而且定義自己也有 lambda
        "emit": {"n": "n", "seen": "[7, 8].map(x, x + others.sum(o, o.score))"},
        "evidence": "others",
    });
    let hit = run_rule(json, &batch()).unwrap().unwrap();
    assert_eq!(
        serde_json::to_value(&hit.emit).unwrap(),
        serde_json::json!({"n": 1, "seen": [8, 9]})
    );
    assert_eq!(hit.evidence, [0]);
}

/// 用到才求值，而且只求值一次。
#[test]
fn definitions_are_lazy_and_cached() {
    let rule = |when: &str| {
        serde_json::json!({
            "id": "r", "message": "acme.AuditEvent", "when": when,
            "let": {"bad": "1 %\n  last.bytes_out", "nested": "bad + 1"},
        })
    };
    let zero = [event().with("score", 1)];
    assert!(run_rule(rule("last.score == 1 || nested > 0"), &zero).unwrap().is_some());
    assert!(run_rule(rule("last.score == 2 && nested > 0"), &zero).unwrap().is_none());
    // 錯誤指向最內層的定義
    let error = run_rule(rule("nested > 0"), &zero).unwrap_err();
    assert_eq!(error.to_string(), "r:let.bad:1:1: division by zero");
    assert!(!error.matched);

    let many = vec![event().with("score", 1); 1000];
    let records: Vec<&dyn Record> = many.iter().map(|record| record as &dyn Record).collect();
    let rule = Rule {
        id: "r".into(),
        definitions: [("total".to_owned(), "records.sum(r, r.score)".to_owned())].into(),
        when: "records.all(r, r.score < total)".into(),
        ..Rule::default()
    };
    // 每次都重算會需要一百萬步以上
    let limits = Limits { max_steps: 20_000, ..Limits::default() };
    assert!(run_rules(&[rule], &records, &limits).remove(0).unwrap().is_some());
}
