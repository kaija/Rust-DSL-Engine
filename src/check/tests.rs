use super::*;
use crate::{
    functions::testing::{Broken, Pick, Spread},
    record::testing::test_schema,
    schema::{FieldDef, Schema, Type},
};

fn env_with(schema: Schema) -> Env {
    Env::builder().schema(schema).function(Pick).function(Broken).aggregate(Spread).build().unwrap()
}

fn env() -> Env {
    env_with(test_schema().clone())
}

fn check(root: &str, source: &str) -> (Node, Vec<Diag>) {
    let env = env();
    let ast = parse(source, 65536, 64).unwrap();
    let mut checker = Checker::new(
        &env,
        root.into(),
        Scope::When,
        Names { lets: &[], emits: &[] },
        Fields::Strict,
    );
    let node = checker.check(&ast.root);
    (node, checker.diags)
}

/// `acme.AuditEvent` 上的運算式型別。
fn ty(source: &str) -> String {
    let (node, diags) = check("acme.AuditEvent", source);
    assert_eq!(diags, [], "{source}");
    node.ty.to_string()
}

/// `acme.AuditEvent` 上的每個錯誤：代碼與被標記的原始碼。
pub(crate) fn errors(source: &str) -> Vec<(ErrorCode, &str)> {
    let (_, diags) = check("acme.AuditEvent", source);
    diags.iter().map(|diag| (diag.code, diag.span.text(source))).collect()
}

fn help(source: &str) -> String {
    let (_, diags) = check("acme.AuditEvent", source);
    assert_eq!(diags.len(), 1, "{source}: {diags:?}");
    diags[0].help.clone().unwrap_or_default()
}

fn rule(json: &str) -> Rule {
    serde_json::from_str(json).unwrap()
}

/// 每個錯誤的規則、段落與代碼。
fn rule_errors(rules: &[Rule]) -> Vec<(String, String, ErrorCode)> {
    let errors = compile_rules(&env(), rules).unwrap_err();
    errors.iter().map(|e| (e.rule_id.clone(), e.section.to_string(), e.code)).collect()
}

#[test]
fn field_access() {
    assert_eq!(ty("last.user_id"), "string");
    assert_eq!(ty("last.geo.country"), "string");
    assert_eq!(ty("last.params"), "map<string, string>");
    assert_eq!(ty("prev"), "list<acme.AuditEvent>");
    assert_eq!(errors("last.usr_id == \"\""), [(ErrorCode::E003, "usr_id")]);
    assert_eq!(help("last.usr_id"), "你是否要找 `user_id`？");
    assert_eq!(errors("last.geo.contry"), [(ErrorCode::E003, "contry")]);
    assert_eq!(errors("last.score.x"), [(ErrorCode::E005, "x")]);
    assert!(help("prev.score").contains("prev.any(x, x.score"));
    assert_eq!(errors("user_id == \"\""), [(ErrorCode::E002, "user_id")]);
    assert!(help("user_id").contains("last.user_id"));
    assert_eq!(help("lsat.user_id"), "你是否要找 `last`？");
    assert!(help("now > last.ts").contains("now(...)"));
}

#[test]
fn arithmetic_types() {
    assert_eq!(ty("last.score + 1"), "int");
    assert_eq!(ty("last.bytes_out + 1"), "uint");
    assert_eq!(ty("1 + last.bytes_out"), "uint");
    assert_eq!(ty("last.bytes_out - 1"), "int");
    assert_eq!(ty("last.bytes_out + 1.5"), "float");
    assert_eq!(ty("last.bytes_out + last.score"), "float");
    assert_eq!(ty("last.score / 2"), "float");
    assert_eq!(ty("last.bytes_out % 2"), "uint");
    assert_eq!(ty("-last.bytes_out"), "int");
    assert_eq!(ty("-last.elapsed"), "duration");
    assert_eq!(ty("last.user_id + \"x\""), "string");
    assert_eq!(ty("now() - 1h"), "timestamp");
    assert_eq!(ty("now() - last.ts"), "duration");
    assert_eq!(ty("1h + 30m"), "duration");
    for source in [
        "last.score % 2.0",
        "last.score % last.bytes_out",
        "last.user_id + 1",
        "1h + now()",
        "now() + now()",
        "now() - 5",
        "1h * 2",
        "-last.user_id",
    ] {
        assert_eq!(errors(source), [(ErrorCode::E005, source)]);
    }
}

#[test]
fn comparison_types() {
    for source in [
        "last.score > last.bytes_out",
        "last.score == 1.5",
        "last.user_id < \"m\"",
        "last.ts >= now() - 1h",
        "last.elapsed > 5m",
        "last.score in [1, 2.5]",
        "last.user_id in prev.map(p, p.user_id)",
        "\"utm\" in last.params",
        "1 in last.codes",
        "1 in []",
    ] {
        assert_eq!(ty(source), "bool", "{source}");
    }
    for source in [
        "last.user_id == 1",
        "last.elapsed > 5",
        "true < false",
        "last.geo == last.geo",
        "prev > 3",
        "[1] == [1]",
        "last.ts > \"2026-01-01\"",
        "1 in [\"a\"]",
    ] {
        assert_eq!(errors(source), [(ErrorCode::E005, source)]);
    }
    assert_eq!(errors("last.user_id in \"abc\""), [(ErrorCode::E005, "\"abc\"")]);
    assert_eq!(errors("1 in last.params"), [(ErrorCode::E005, "1")]);
}

#[test]
fn enums_compare_with_names() {
    assert_eq!(ty("last.type == \"EXPORT\""), "bool");
    assert_eq!(ty("\"EXPORT\" != last.type"), "bool");
    assert_eq!(ty("last.type in [\"LOGIN_OK\", \"LOGIN_FAIL\"]"), "bool");
    assert_eq!(ty("last.type == last.type"), "bool");
    assert_eq!(ty("\"EXPORT\" in prev.map(p, p.type)"), "bool");
    assert_eq!(errors("last.type == \"EXPROT\""), [(ErrorCode::E005, "\"EXPROT\"")]);
    assert_eq!(help("last.type == \"EXPROT\""), "你是否要找 `EXPORT`？");
    assert_eq!(errors("last.type in [\"EXPORT\", \"NO\"]"), [(ErrorCode::E005, "\"NO\"")]);
    assert!(help("last.type == \"other\"").contains("LOGIN_OK"));
    assert!(help("last.type == 3").contains("int(...)"));
    assert!(help("last.type == last.user_id").contains("string(...)"));
}

#[test]
fn independent_errors_are_all_reported() {
    assert_eq!(
        errors("last.usr_id.lower() == \"x\" && (last.scroe + 1) * 2 > 3 && last.score > 0"),
        [(ErrorCode::E003, "usr_id"), (ErrorCode::E003, "scroe")]
    );
    assert_eq!(errors("!last.nope && prev.any(p, p.nope)").len(), 2);
}

#[test]
fn logic_and_conditional() {
    assert_eq!(errors("last.score && true"), [(ErrorCode::E005, "last.score")]);
    assert!(help("last.score && true").contains("has("));
    assert_eq!(ty("true ? 1 : 2.5"), "float");
    assert_eq!(ty("true ? 1 : last.bytes_out"), "uint");
    assert_eq!(ty("true ? [] : [1]"), "list<int>");
    assert_eq!(errors("true ? 1 : \"a\""), [(ErrorCode::E005, "\"a\"")]);
    assert_eq!(errors("[1, \"a\"]"), [(ErrorCode::E005, "\"a\"")]);
}

#[test]
fn function_calls() {
    let shape = |source| {
        let (node, diags) = check("acme.AuditEvent", source);
        assert_eq!(diags, []);
        let spans = regex::Regex::new(r"Span \{ start: \d+, end: \d+ \}").unwrap();
        spans.replace_all(&format!("{node:?}"), "").into_owned()
    };
    assert_eq!(shape("last.user_id.lower()"), shape("lower(last.user_id)"));

    // 完全相同優先，其次才是轉型後相符
    assert_eq!(ty("pick(1)"), "int");
    assert_eq!(ty("pick(last.bytes_out)"), "float");
    assert_eq!(ty("pick(\"a\", \"b\", \"c\")"), "string");
    assert_eq!(errors("pick()"), [(ErrorCode::E007, "pick")]);
    assert_eq!(errors("pick(\"a\", 1)"), [(ErrorCode::E007, "pick")]);
    assert!(help("pick(true)").contains("`pick(string, string...)`"));

    assert_eq!(errors("lowr(last.user_id)"), [(ErrorCode::E006, "lowr")]);
    assert_eq!(help("lowr(last.user_id)"), "你是否要找 `lower`？");
    assert_eq!(errors("count(prev)"), [(ErrorCode::E006, "count")]);
    assert_eq!(errors("spread(prev)"), [(ErrorCode::E006, "spread")]);

    assert_eq!(errors("bucket(last.score, [1, 2], [\"a\"])"), [(ErrorCode::E008, "[\"a\"]")]);
    assert_eq!(ty("bucket(last.score, [1, 2], [\"a\", \"b\", \"c\"])"), "string");
}

#[test]
fn collection_types() {
    for (source, expected) in [
        ("prev.count()", "int"),
        ("prev.count(p, p.score > 1)", "int"),
        ("prev.any(p, true)", "bool"),
        ("prev.filter(p, true)", "list<acme.AuditEvent>"),
        ("prev.map(p, p.type)", "list<acme.EventType>"),
        ("prev.first().score", "int"),
        ("prev.sum(p, p.bytes_out)", "uint"),
        ("prev.avg(p, p.score)", "float"),
        ("prev.avg(p, p.elapsed)", "duration"),
        ("prev.min(p, p.ts)", "timestamp"),
        ("prev.unique(p, p.user_id)", "list<string>"),
        ("prev.top(p, p.user_id, 3)", "list<string>"),
        ("prev.map(p, p.user_id).top(3)", "list<string>"),
        ("prev[0].score", "int"),
        ("records.tail(3)", "list<acme.AuditEvent>"),
        ("prev.map(p, p.score).tail(prev.count())", "list<int>"),
        ("prev.busiest(p, p.ts, 1h)", "list<acme.AuditEvent>"),
        ("prev.busiest(p, p.ts, last.elapsed)", "list<acme.AuditEvent>"),
        ("prev.map(p, p.ts).busiest(1h)", "list<timestamp>"),
        ("last.codes[1]", "string"),
        ("last.params[\"k\"]", "string"),
        ("records.spread(r, r.score)", "float"),
        ("records.spread(r, r.score, 2)", "float"),
        ("[1.5, 2].spread()", "float"),
        ("[1.5, 2].spread(2)", "float"),
    ] {
        assert_eq!(ty(source), expected, "{source}");
    }
    for (source, code, marked) in [
        ("prev.count(p)", ErrorCode::E007, "count"),
        ("prev.any()", ErrorCode::E007, "any"),
        ("prev.sum()", ErrorCode::E005, "sum"),
        ("prev.count(p, p.score)", ErrorCode::E005, "p.score"),
        ("prev.sum(p, p.user_id)", ErrorCode::E005, "p.user_id"),
        ("prev.unique(p, p.geo)", ErrorCode::E005, "p.geo"),
        ("prev.top(p, p.user_id, -1)", ErrorCode::E008, "-1"),
        ("prev.top(p, p.user_id, 1.5)", ErrorCode::E005, "1.5"),
        ("prev[-1]", ErrorCode::E008, "-1"),
        ("prev.tail(-1)", ErrorCode::E008, "-1"),
        // 型別不對時說型別，不說負數
        ("prev.tail(-1h)", ErrorCode::E005, "-1h"),
        ("prev.busiest(p, p.ts, -60)", ErrorCode::E005, "-60"),
        ("prev.tail()", ErrorCode::E007, "tail"),
        ("prev.tail(p, p.score, 3)", ErrorCode::E007, "tail"),
        ("prev.tail(\"3\")", ErrorCode::E005, "\"3\""),
        ("prev.busiest(p, p.ts)", ErrorCode::E007, "busiest"),
        ("prev.busiest(p, p.score, 1h)", ErrorCode::E005, "p.score"),
        ("prev.busiest(1h)", ErrorCode::E005, "busiest"),
        ("prev.busiest(p, p.ts, 60)", ErrorCode::E005, "60"),
        ("prev.busiest(p, p.ts, -1h)", ErrorCode::E008, "-1h"),
        ("prev[\"a\"]", ErrorCode::E005, "\"a\""),
        ("last.codes[\"a\"]", ErrorCode::E005, "\"a\""),
        ("last.user_id.sum()", ErrorCode::E005, "sum"),
        ("last.user_id[0]", ErrorCode::E005, "last.user_id"),
        ("[].first()", ErrorCode::E005, "[]"),
        ("records.spread(r, r.user_id)", ErrorCode::E007, "spread"),
        ("records.spread(1, 2, 3, 4, 5)", ErrorCode::E007, "spread"),
        ("prev.count(1, true)", ErrorCode::E007, "1"),
    ] {
        assert_eq!(errors(source), [(code, marked)], "{source}");
    }
}

#[test]
fn lambda_parameters() {
    assert_eq!(ty("prev.any(p, records.any(r, r.score == p.score))"), "bool");
    assert_eq!(ty("prev.any(p, p.score > 0) && prev.any(p, p.score > 1)"), "bool");
    for (source, marked) in [
        ("prev.any(p, records.any(p, true))", "p"),
        ("prev.any(last, true)", "last"),
        ("prev.any(true, true)", "true"),
    ] {
        assert_eq!(errors(source), [(ErrorCode::E009, marked)], "{source}");
    }
    assert_eq!(errors("prev.any(p, true) && p.score > 0"), [(ErrorCode::E002, "p")]);
}

#[test]
fn has_and_conversions() {
    assert_eq!(ty("has(last.score) && has(last.geo.city) && has(prev[0])"), "bool");
    assert_eq!(ty("has(last.params[\"k\"])"), "bool");
    assert_eq!(errors("has(1 + 1)"), [(ErrorCode::E007, "1 + 1")]);
    assert_eq!(errors("has(last)"), [(ErrorCode::E007, "last")]);
    assert_eq!(errors("has()"), [(ErrorCode::E007, "has")]);
    assert_eq!(errors("last.score.has()"), [(ErrorCode::E006, "has")]);

    assert_eq!(ty("int(last.type) + int(\"3\") + int(true)"), "int");
    assert_eq!(ty("string(last.type) + string(last.ts)"), "string");
    assert_eq!(ty("float(last.bytes_out) + float(\"1\")"), "float");
    assert_eq!(ty("bool(\"true\")"), "bool");
    assert_eq!(ty("length(last.user_id) + last.params.length() + prev.length()"), "int");
    assert_eq!(errors("int(last.ts)"), [(ErrorCode::E007, "last.ts")]);
    assert_eq!(errors("string(last.geo)"), [(ErrorCode::E007, "last.geo")]);
    assert_eq!(errors("length(5)"), [(ErrorCode::E007, "5")]);
}

#[test]
fn records_differ_from_messages() {
    let kind = |source| check("acme.AuditEvent", source).0.ty;
    assert!(matches!(kind("records.filter(r, true).last()"), Ty::Record(_)));
    assert!(matches!(kind("records[0]"), Ty::Record(_)));
    assert!(matches!(kind("records.map(r, r.geo).first()"), Ty::Message(_)));
    assert_eq!(ty("true ? records.map(r, r.geo) : [last.geo]"), "list<acme.Geo>");
}

#[test]
fn full_example_compiles() {
    let json = include_str!("../../tests/fixtures/rules.json");
    let rules: Vec<Rule> = serde_json::from_str(json).unwrap();
    let compiled = compile_rules(&env(), &rules).unwrap_or_else(|errors| panic!("{errors}"));
    let example = compiled.iter().find(|rule| &*rule.id == "export-after-fails").unwrap();
    assert_eq!(&*example.message, "acme.AuditEvent");
    let emit: Vec<_> = example.emit.iter().map(|(name, _)| &**name).collect();
    assert_eq!(emit, ["fails", "level"]);
}

#[test]
fn emit_order_and_cycles() {
    let order = |json| {
        let compiled = compile_rules(&env(), &[rule(json)]).unwrap();
        compiled[0].emit.iter().map(|(name, _)| name.to_string()).collect::<Vec<_>>()
    };
    let json = r#"{"id": "r", "message": "acme.Order", "when": "true",
                   "emit": {"a": "b + c", "b": "c * 2", "c": "last.amount"}}"#;
    assert_eq!(order(json), ["c", "b", "a"]);

    let cyclic = rule(r#"{"id": "r", "when": "true", "emit": {"a": "b", "b": "a", "c": "1"}}"#);
    let errors = compile_rules(&env(), &[cyclic]).unwrap_err();
    let cycles: Vec<_> = errors.iter().map(|e| (e.code, &*e.message)).collect();
    assert_eq!(cycles, [(ErrorCode::E010, "emit 循環引用：a → b → a")]);
}

/// `acme.AuditEvent` 規則的錯誤：段落、代碼、被標記的原始碼。
fn let_errors(json: serde_json::Value) -> Vec<(String, ErrorCode, String)> {
    let mut rule: Rule = serde_json::from_value(json).unwrap();
    rule.message = crate::rule::OneOrMany(vec!["acme.AuditEvent".into()]);
    let Err(errors) = compile_rules(&env(), &[rule]) else { return Vec::new() };
    errors
        .iter()
        .map(|e| {
            let marked = e.source_line.get(e.span.clone()).unwrap_or_default();
            (e.section.to_string(), e.code, marked.to_owned())
        })
        .collect()
}

#[test]
fn definitions() {
    // 不看書寫順序；可以是 record、list、常數，也可以原樣輸出
    let valid = serde_json::json!({
        "id": "r",
        "let": {
            "a_total": "fails.count()",
            "fails": "prev.filter(p, p.type in kinds && p.bytes_out > limit)",
            "kinds": "[\"LOGIN_FAIL\", \"EXPORT\"]",
            "limit": "100",
            "bounds": "[1, 2]",
            "home": "last.geo",
        },
        "when": "a_total > 3 && home.country == \"TW\" && last.type in kinds",
        "emit": {
            "a_total": "a_total",
            "level": "bucket(a_total, bounds, [\"a\", \"b\", \"c\"])",
            "twice": "a_total * 2",
        },
        "evidence": "fails",
    });
    assert_eq!(let_errors(valid), []);

    let errors = |definitions: serde_json::Value, when: &str| {
        let errors = let_errors(serde_json::json!({"id": "r", "let": definitions, "when": when}));
        errors.iter().map(|(s, code, text)| format!("{s} {code:?} {text}")).collect::<Vec<_>>()
    };
    let one = |source: &str| serde_json::json!({ "x": source });
    // 定義裡的錯誤只在定義處回報一次，沒用到也會檢查
    assert_eq!(errors(one("last.nope"), "x > 1 && x < 5"), ["let.x E003 nope"]);
    assert_eq!(errors(one("last."), "x > 1"), ["let.x E001 "]);
    assert_eq!(errors(one("1 + true"), "true"), ["let.x E005 1 + true"]);
    assert_eq!(errors(one("[]"), "true"), ["let.x E005 []"]);
    assert_eq!(errors(one("msg.score"), "true"), ["let.x E014 msg"]);
    assert_eq!(errors(one("last.score"), "x"), ["when E014 x"]);
    assert_eq!(errors(one("[\"EXPROT\"]"), "last.type in x"), ["when E005 x"]);
    assert_eq!(errors(one("prev"), "xs.count() > 1"), ["when E002 xs"]);
    assert_eq!(errors(one("prev"), "x.any(x, true)"), ["when E009 x"]);
    let cycle = serde_json::json!({"a": "b + 1", "b": "a + 1"});
    assert_eq!(errors(cycle, "a > 1"), ["let.a E010 "]);
    assert_eq!(errors(serde_json::json!({"last": "1"}), "true"), ["let.last E009 "]);
}

#[test]
fn definitions_and_other_sections() {
    let errors = |section: &str, value: serde_json::Value| {
        let mut json = serde_json::json!({
            "id": "r", "let": {"n": "prev.count()"}, "when": "n > 1", "emit": {"e": "n"},
        });
        json[section] = value;
        let errors = let_errors(json);
        errors.iter().map(|(s, code, _)| format!("{s} {code:?}")).collect::<Vec<_>>()
    };
    assert_eq!(errors("group_by", "n".into()), ["group_by[0] E014"]);
    assert_eq!(errors("when", "e > 1".into()), ["when E014"]);
    assert_eq!(errors("let", serde_json::json!({"n": "e"})), ["let.n E014"]);
    // 同名但值不同會有兩種意思
    assert_eq!(errors("emit", serde_json::json!({"n": "n + 1"})), ["emit.n E009"]);
    assert_eq!(errors("emit", serde_json::json!({"n": "n", "m": "n + 1"})), Vec::<String>::new());
}

#[test]
fn definitions_have_a_depth_limit() {
    let chain = |length: usize| {
        let names = (0..length).map(|i| match i {
            0 => ("a0".to_owned(), "prev.count()".to_owned()),
            _ => (format!("a{i}"), format!("a{} + 1", i - 1)),
        });
        Rule {
            id: "r".into(),
            message: crate::rule::OneOrMany(vec!["acme.AuditEvent".into()]),
            when: format!("a{} > 0", length - 1),
            definitions: names.collect(),
            ..Rule::default()
        }
    };
    assert!(compile_rules(&env(), &[chain(30)]).is_ok());
    let errors = rule_errors(&[chain(40)]);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].2, ErrorCode::E013);
    // 很長的引用鏈不可以讓 stack 溢位
    assert!(rule_errors(&[chain(3000)]).iter().all(|(_, _, code)| *code == ErrorCode::E013));
}

#[test]
fn section_rules() {
    let section = |section: &str, value: &str| {
        let mut json = serde_json::json!({
            "id": "r", "message": "acme.AuditEvent", "when": "true", "emit": {"n": "1"},
        });
        match section {
            "emit" => json["emit"]["x"] = value.into(),
            _ => json[section] = value.into(),
        }
        match compile_rules(&env(), &[serde_json::from_value(json).unwrap()]) {
            Ok(_) => "ok".to_owned(),
            Err(errors) => {
                errors.iter().map(|e| format!("{:?}", e.code)).collect::<Vec<_>>().join(" ")
            }
        }
    };
    for (name, value, expected) in [
        ("group_by", "msg.user_id", "ok"),
        ("group_by", "msg.type", "ok"),
        ("group_by", "last.user_id", "E014"),
        ("group_by", "msg.geo", "E014"),
        ("group_by", "msg.score / 2", "E014"),
        ("when", "last.score", "E014"),
        ("when", "msg.score > 1", "E014"),
        ("when", "n > 0", "E014"),
        ("emit", "n + 1", "ok"),
        ("emit", "prev.map(p, p.type)", "ok"),
        ("emit", "last.geo", "E014"),
        ("emit", "last.params", "E014"),
        ("emit", "[]", "E005"),
        ("evidence", "last", "ok"),
        ("evidence", "prev.filter(p, true)", "ok"),
        ("evidence", "[last, prev.first()]", "ok"),
        ("evidence", "last.geo", "E014"),
        ("evidence", "n", "E014"),
    ] {
        assert_eq!(section(name, value), expected, "{name}: {value}");
    }
}

#[test]
fn every_error_is_reported_at_once() {
    let rules = [
        rule(r#"{"id": "a", "when": "last.nope && ("}"#),
        rule(
            r#"{"id": "b", "message": ["acme.Order", "acme.Odrer"], "when": "last.amout > 1",
                 "emit": {"last": "1", "x": "last.contry"}, "evidence": "1 +"}"#,
        ),
        rule(r#"{"id": "a", "message": "acme.Geo", "when": "true"}"#),
        rule(r#"{"id": " ", "when": "true"}"#),
    ];
    let expected = [
        ("a", "when", ErrorCode::E001),
        ("b", "message", ErrorCode::E011),
        ("b", "evidence", ErrorCode::E001),
        ("b", "emit.last", ErrorCode::E009),
        ("b", "when", ErrorCode::E003),
        ("b", "emit.x", ErrorCode::E003),
        ("a", "rule", ErrorCode::E012),
        ("a", "message", ErrorCode::E011),
        (" ", "rule", ErrorCode::E012),
    ];
    let expected: Vec<_> =
        expected.iter().map(|(id, s, code)| (id.to_string(), s.to_string(), *code)).collect();
    assert_eq!(rule_errors(&rules), expected);
}

/// 沒寫 `message` 的規則：每個型別的缺欄位，或錯誤。
fn open_rule(env: &Env, when: &str) -> Result<Vec<(String, Vec<String>)>, CompileErrors> {
    let rule = Rule { id: "r".into(), when: when.into(), ..Rule::default() };
    let compiled = compile_rules(env, &[rule])?;
    Ok(compiled.into_iter().map(|rule| (rule.message.to_string(), rule.missing)).collect())
}

fn missing(when: &str) -> Vec<(String, Vec<String>)> {
    let mut all = open_rule(&env(), when).unwrap_or_else(|errors| panic!("{errors}"));
    assert_eq!(all.len(), 3);
    all.retain(|(_, fields)| !fields.is_empty());
    all
}

#[test]
fn missing_fields_become_defaults() {
    let expect = |entries: &[(&str, &[&str])]| -> Vec<(String, Vec<String>)> {
        entries
            .iter()
            .map(|(ty, fields)| (ty.to_string(), fields.iter().map(ToString::to_string).collect()))
            .collect()
    };
    let (audit, order, ping) = ("acme.AuditEvent", "acme.Order", "acme.Ping");
    assert_eq!(
        missing("last.country == \"TW\""),
        expect(&[(audit, &["country"]), (ping, &["country"])])
    );
    // 沒有任何型別同時擁有兩個欄位
    assert_eq!(
        missing("last.score == 1 || last.amount > 5"),
        expect(&[(audit, &["amount"]), (order, &["score"]), (ping, &["amount", "score"])])
    );
    assert_eq!(
        missing("last.items.any(i, i.sku == \"A\")"),
        expect(&[(audit, &["items"]), (ping, &["items"])])
    );
    assert_eq!(
        missing("last.geo.country == \"TW\" && has(last.geo)"),
        expect(&[(order, &["geo"]), (ping, &["geo"])])
    );
    assert_eq!(
        missing("last.type in [\"EXPORT\"] && last.bytes_out > 1 && last.codes[1] == \"\""),
        expect(&[
            (order, &["bytes_out", "codes", "type"]),
            (ping, &["bytes_out", "codes", "type"])
        ])
    );
    assert_eq!(missing("prev.count() > 3"), []);
}

/// 欄位分屬不同型別，而且一個用在另一個的 lambda、索引或個數裡。
#[test]
fn missing_fields_inside_each_other() {
    for when in [
        "last.items.any(i, i.sku == last.note)",
        "last.items.map(i, last.note).count() > 0",
        "records[last.points].score > 0",
        "records.tail(last.points).any(r, r.score > 0)",
        "records.filter(r, r.points in [1]).first().score > 0",
        "[last.items].map(x, last).first().score > 0",
        "last.items.spread(i, last.score) > 0",
        "records.top(r, r.note, last.points).count() > 0",
    ] {
        let missing: Vec<_> = missing(when).into_iter().map(|(ty, _)| ty).collect();
        assert_eq!(missing, ["acme.AuditEvent", "acme.Order", "acme.Ping"], "{when}");
    }
    // 集合本身有錯時，參數裡獨立的錯誤也會回報
    assert_eq!(
        errors("last.nope.any(p, p.x > 1 && last.scroe > 1)"),
        [(ErrorCode::E003, "nope"), (ErrorCode::E003, "scroe")]
    );
    assert_eq!(errors("last.nope.count(p)"), [(ErrorCode::E003, "nope")]);
}

#[test]
fn missing_fields_through_definitions() {
    let rule = rule(
        r#"{"id": "r", "let": {"place": "last.geo", "goods": "last.items"},
            "when": "place.country == \"TW\" || goods.any(g, g.sku == \"A\")"}"#,
    );
    let compiled = compile_rules(&env(), &[rule]).unwrap_or_else(|errors| panic!("{errors}"));
    let missing: Vec<_> =
        compiled.iter().map(|rule| (&*rule.message, rule.missing.join(" "))).collect();
    assert_eq!(
        missing,
        [
            ("acme.AuditEvent", "items".to_owned()),
            ("acme.Order", "geo".to_owned()),
            ("acme.Ping", "geo items".to_owned())
        ]
    );
}

#[test]
fn unknown_fields_in_open_rules() {
    let errors = open_rule(&env(), "last.contry == \"TW\"").unwrap_err();
    let errors: Vec<_> = errors.iter().collect();
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].code, ErrorCode::E003);
    assert_eq!(errors[0].help.as_deref(), Some("你是否要找 `country`？"));
}

#[test]
fn conflicting_types_in_open_rules() {
    let field = |name, ty| FieldDef::new(name, 1, ty);
    let schema = Schema::builder()
        .message("t.A", vec![field("x", Type::String)])
        .message("t.B", vec![field("x", Type::Int)])
        .message("t.C", vec![field("y", Type::Int)])
        .root("t.A")
        .root("t.B")
        .root("t.C")
        .build()
        .unwrap();
    let env = env_with(schema);
    let error = |when| {
        let errors = open_rule(&env, when).unwrap_err();
        errors.iter().map(|e| (e.code, e.message.clone())).collect::<Vec<_>>()
    };
    let conflict = error("has(last.x)");
    assert_eq!(conflict.len(), 1);
    assert_eq!(conflict[0].0, ErrorCode::E004);
    assert!(conflict[0].1.contains("string、int"), "{}", conflict[0].1);
    // 欄位存在但型別不合時，指出是哪個型別
    let mismatch = error("last.x == 1");
    assert!(mismatch.iter().any(|(code, text)| *code == ErrorCode::E005 && text.contains("t.A")));
}
