//! 公開 API：編譯、求值、選項、解碼與輸出格式。
#![allow(clippy::unwrap_used)]

mod common;

use common::{FIXTURES, audit, hit_ids, message, options, order, ping, rules, schema};
use jiff::Timestamp;
use prost_reflect::{DynamicMessage, prost::Message};
use protorule::{
    DecodeError, Engine, Env, ErrorCode, EvalError, EvalOptions, FieldDef, Limits, RuleErrorKind,
    RuleSet, Schema, Section, Type,
};
use serde_json::json;

fn env() -> Env {
    Env::builder().schema(schema()).build().unwrap()
}

fn engine(json: serde_json::Value) -> Engine {
    Engine::new(env(), rules(json)).unwrap()
}

/// 執行 `tests/fixtures` 的規則與資料。
///
/// 要試寫規則，修改 `rules.json` 與 `batches.json` 後執行：
/// `cargo test --test engine fixture_rules -- --nocapture`
#[test]
fn fixture_rules() {
    #[derive(serde::Deserialize)]
    struct Batch {
        name: String,
        message: String,
        records: Vec<serde_json::Value>,
        hits: Vec<String>,
    }
    let read = |file: &str| std::fs::read_to_string(format!("{FIXTURES}/{file}")).unwrap();
    let engine = Engine::new(env(), serde_json::from_str(&read("rules.json")).unwrap());
    let engine = engine.unwrap_or_else(|errors| panic!("{errors}"));
    let batches: Vec<Batch> = serde_json::from_str(&read("batches.json")).unwrap();

    let mut wrong = Vec::new();
    for batch in batches {
        println!("\n■ {}（{} 筆 {}）", batch.name, batch.records.len(), batch.message);
        let records = batch.records.iter();
        let records: Vec<_> =
            records.map(|record| message(&batch.message, &record.to_string())).collect();
        let result = engine.eval(&records, &options()).unwrap();
        for hit in &result.hits {
            println!("{}", serde_json::to_string_pretty(hit).unwrap());
        }
        for error in &result.errors {
            println!("執行期錯誤 {error}");
        }
        if hit_ids(&result) != batch.hits || !result.errors.is_empty() {
            wrong.push(format!("{}：預期 {:?}，得到 {result:?}", batch.name, batch.hits));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn only_applicable_rules_run() {
    let engine = engine(json!([
        { "id": "any-1", "when": "last.user_id == \"u\"" },
        { "id": "order", "message": "acme.Order", "when": "last.amount > 10" },
        { "id": "audit", "message": "acme.AuditEvent", "when": "last.score > 10" },
        { "id": "both", "message": ["acme.Order", "acme.AuditEvent"], "when": "true" },
        { "id": "any-2", "when": "true" },
    ]));
    let run = |record: DynamicMessage| {
        let result = engine.eval(&[record], &options()).unwrap();
        assert!(result.errors.is_empty());
        hit_ids(&result).join(" ")
    };
    // 結果依規則在清單裡的順序
    assert_eq!(run(audit(r#"{"userId": "u", "score": 11}"#)), "any-1 audit both any-2");
    assert_eq!(run(order(r#"{"userId": "u", "amount": 11}"#)), "any-1 order both any-2");
    assert_eq!(run(ping("{}")), "any-2");
}

#[test]
fn failing_rule_does_not_affect_others() {
    let engine = engine(json!([
        { "id": "before", "when": "true" },
        { "id": "broken", "when": "last.amount > 0", "emit": { "x": "1 / (last.amount - 5)" } },
        { "id": "broken-too", "when": "\n int(last.user_id) > 1" },
        { "id": "after", "when": "true" },
    ]));
    let result = engine.eval(&[order(r#"{"amount": 5, "userId": "u"}"#)], &options()).unwrap();
    assert_eq!(hit_ids(&result), ["before", "after"]);

    let [first, second] = &result.errors[..] else { panic!("{:?}", result.errors) };
    assert_eq!((&*first.rule_id, &first.section), ("broken", &Section::Emit("x".into())));
    assert_eq!((&first.kind, first.matched), (&RuleErrorKind::DivisionByZero, true));
    assert_eq!((&*second.rule_id, second.line, second.column), ("broken-too", 2, 2));
    assert!(!second.matched);
    assert_eq!(
        serde_json::to_value(&result.errors).unwrap(),
        json!([
            { "rule_id": "broken", "section": { "emit": "x" }, "line": 1, "column": 1,
              "matched": true, "kind": "division_by_zero" },
            { "rule_id": "broken-too", "section": "when", "line": 2, "column": 2,
              "matched": false, "kind": { "conversion": "string is not a valid int" } },
        ])
    );
}

#[test]
fn same_input_gives_same_json() {
    let rule = json!([{
        "id": "r", "tags": ["t"], "group_by": ["msg.user_id", "msg.type"], "when": "true",
        "message": "acme.AuditEvent",
        "let": { "scores": "records.map(r, r.score)" },
        "emit": { "at": "now()", "total": "scores.sum()", "b": "1", "a": "2", "scores": "scores" },
        "evidence": "records",
    }]);
    let batch: Vec<_> = [r#"{"userId": "a", "score": 1}"#, r#"{"userId": "a", "score": 2}"#]
        .iter()
        .map(|json| audit(json))
        .collect();
    let run = || {
        let result = engine(rule.clone()).eval(&batch, &options()).unwrap();
        serde_json::to_string(&result).unwrap()
    };
    let expected = r#"{"version":1,"hits":[{"rule_id":"r","tags":["t"],"key":["a","EVENT_TYPE_UNSPECIFIED"],"emit":{"a":2,"at":"2026-03-01T12:00:00Z","b":1,"scores":[1,2],"total":3},"evidence":[0,1]}],"errors":[]}"#;
    for _ in 0..5 {
        assert_eq!(run(), expected);
    }
}

#[test]
fn time_options() {
    let engine = engine(json!([{
        "id": "r", "when": "true",
        "emit": { "now": "to_millis(now())", "today": "date(now())" },
    }]));
    let run = |options: &EvalOptions| {
        let result = engine.eval(&[ping("{}")], options).unwrap();
        serde_json::to_value(&result.hits[0].emit).unwrap()
    };
    // 沒指定就是目前時間
    let before = Timestamp::now().as_millisecond();
    let now = run(&EvalOptions::new())["now"].as_i64().unwrap();
    assert!((before..=Timestamp::now().as_millisecond()).contains(&now));

    let late = EvalOptions::new().now("2026-01-14T23:59:00Z".parse().unwrap());
    assert_eq!(run(&late)["today"], "2026-01-14T00:00:00Z");
    let taipei = late.tz_name("Asia/Taipei").unwrap();
    assert_eq!(run(&taipei)["today"], "2026-01-14T16:00:00Z");

    let unknown = EvalOptions::new().tz_name("Asia/Taipe").unwrap_err();
    assert_eq!(unknown.to_string(), "unknown time zone \"Asia/Taipe\"");
}

#[test]
fn invalid_batches() {
    let roots = Schema::from_descriptor_pool(common::pool(), &["acme.AuditEvent"]).unwrap();
    let env = Env::builder().schema(roots).build().unwrap();
    // 沒有任何規則也要檢查
    let engine = Engine::new(env, Vec::new()).unwrap();
    let eval = |batch: &[DynamicMessage]| engine.eval(batch, &options());

    assert!(eval(&[audit("{}")]).unwrap().hits.is_empty());
    assert_eq!(eval(&[]).unwrap_err(), EvalError::EmptyBatch);
    assert_eq!(
        eval(&[audit("{}"), audit("{}"), order("{}"), ping("{}")]).unwrap_err(),
        EvalError::MixedBatch {
            index: 2,
            expected: "acme.AuditEvent".into(),
            actual: "acme.Order".into(),
        }
    );
    assert_eq!(
        eval(&[order("{}")]).unwrap_err(),
        EvalError::UnknownMessageType("acme.Order".into())
    );
}

#[test]
fn batch_of_references() {
    let engine = engine(json!([{ "id": "r", "when": "records.sum(r, r.score) == 3" }]));
    let (first, last) = (audit(r#"{"score": 1}"#), audit(r#"{"score": 2}"#));
    let result = engine.eval(&[&first, &last], &options()).unwrap();
    assert_eq!(hit_ids(&result), ["r"]);
}

#[test]
fn compile_without_engine() {
    let good = rules(json!([{ "id": "r", "when": "true" }]));
    let compiled = env().compile(good).unwrap();
    assert_eq!(compiled.version(), 0);
    assert_eq!(compiled.eval(&[ping("{}")], &options()).unwrap().version, 0);

    // 一次列出所有規則的錯誤
    let bad = rules(json!([
        { "id": "a", "when": "last.nope" },
        { "id": "b", "when": "true" },
        { "id": "c", "when": "1 +" , "message": "acme.Nope" },
    ]));
    let errors = env().compile(bad).unwrap_err();
    let found: Vec<_> = errors.iter().map(|error| (&*error.rule_id, error.code)).collect();
    assert_eq!(found, [("a", ErrorCode::E003), ("c", ErrorCode::E011), ("c", ErrorCode::E001)]);
}

#[test]
fn limits_apply() {
    let mut limits = Limits::default();
    limits.max_steps = 5;
    let env = Env::builder().schema(schema()).limits(limits).build().unwrap();
    let rule = json!([{ "id": "r", "when": "records.all(r, true)" }]);
    let engine = Engine::new(env, rules(rule)).unwrap();
    let result = engine.eval(&vec![ping("{}"); 10], &options()).unwrap();
    assert_eq!(result.errors[0].kind, RuleErrorKind::StepLimit);
}

#[test]
fn report_lists_types_and_missing_fields() {
    let compiled = env().compile(rules(json!([
        { "id": "all", "when": "last.amount < 100 && last.user_id != \"\"" },
        { "id": "one", "message": "acme.Ping", "when": "true" },
    ])));
    assert_eq!(
        serde_json::to_value(compiled.unwrap().report()).unwrap(),
        json!({
            "version": 0,
            "rules": [
                { "rule_id": "all", "applies_to": {
                    "acme.AuditEvent": ["amount"],
                    "acme.Order": [],
                    "acme.Ping": ["amount", "user_id"],
                } },
                { "rule_id": "one", "applies_to": { "acme.Ping": [] } },
            ],
        })
    );
}

#[test]
fn decode() {
    let engine = engine(json!([{ "id": "r", "when": "last.user_id == \"u-1\"" }]));
    let snapshot = engine.snapshot();
    let bytes = audit(r#"{"userId": "u-1"}"#).encode_to_vec();
    let record = snapshot.decode("acme.AuditEvent", &bytes).unwrap();
    assert_eq!(hit_ids(&snapshot.eval(&[record], &options()).unwrap()), ["r"]);

    // Geo 在 schema 裡，但不能當作 batch
    for name in ["acme.Nope", "acme.Geo"] {
        let error = snapshot.decode(name, &bytes).unwrap_err();
        assert!(matches!(&error, DecodeError::UnknownMessageType(found) if found == name));
    }
    let error = snapshot.decode("acme.AuditEvent", &bytes[..2]).unwrap_err();
    assert!(matches!(error, DecodeError::Malformed { .. }));
    assert!(error.to_string().starts_with("cannot decode acme.AuditEvent: "));

    let fields = vec![FieldDef::new("id", 1, Type::String)];
    let manual = Schema::builder().message("t.M", fields).root("t.M").build().unwrap();
    let manual = Env::builder().schema(manual).build().unwrap().compile(Vec::new()).unwrap();
    assert!(matches!(manual.decode("t.M", &[]), Err(DecodeError::NoDescriptorPool)));
}

#[test]
fn shareable_between_threads() {
    fn check<T: Send + Sync + 'static>() {}
    check::<Engine>();
    check::<Env>();
    check::<RuleSet>();
    check::<EvalOptions>();
}
