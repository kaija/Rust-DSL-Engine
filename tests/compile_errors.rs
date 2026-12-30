//! 每個編譯錯誤代碼的位置與建議。
//!
//! `«»` 標出預期被標記的範圍，行與欄由它算出；沒有對應原始碼的錯誤放在開頭。
#![allow(clippy::unwrap_used, clippy::panic)]

mod common;

use std::collections::BTreeSet;

use common::{rules, schema};
use protorule::{CompileError, Env, FieldDef, Schema, Type};
use serde_json::{Value as Json, json};

struct Case {
    code: &'static str,
    section: &'static str,
    /// 出錯的那段運算式
    source: String,
    /// 建議必須包含的文字；空的代表沒有建議
    help: &'static str,
    rules: Json,
    schema: Schema,
}

/// 只有 `when` 的規則。
fn when(code: &'static str, source: &str, help: &'static str) -> Case {
    let rule = json!({ "id": "r", "message": "acme.AuditEvent", "when": source });
    Case {
        code,
        section: "when",
        source: source.into(),
        help,
        rules: json!([rule]),
        schema: schema(),
    }
}

/// 在一條正常的規則改掉一個欄位，出錯的位置是該欄位的 `source`。
fn part(
    code: &'static str,
    section: &'static str,
    source: &str,
    help: &'static str,
    (field, value): (&str, Json),
) -> Case {
    let mut rule = json!({ "id": "r", "message": "acme.AuditEvent", "when": "true" });
    rule[field] = value;
    Case { code, section, source: source.into(), help, rules: json!([rule]), schema: schema() }
}

fn cases() -> Vec<Case> {
    let chain: serde_json::Map<_, _> = (0..40)
        .map(|i| match i {
            0 => ("a0".to_owned(), "1".into()),
            _ => (format!("a{i}"), format!("a{} + 1", i - 1).into()),
        })
        .collect();

    let mut cases = vec![
        when("E001", "last.score «=» 1", "比較相等要寫成 `==`"),
        when("E001", "last.score > 1 «and» true", "「而且」要寫成 `&&`"),
        when("E001", "true «OR» false", "「或」要寫成 `||`"),
        when("E001", "1 < 2 «<» 3", "`a < b && b < c`"),
        when("E001", "last.user_id == «\"abc»", "補上 `\"`"),
        when("E001", "matches(last.user_id, \"«\\d»+\")", "原始字串"),
        when("E001", "last.score >«»", ""),
        when("E001", "last.user_id == \"中文\"\n  && last.score «=» 1", "比較相等要寫成 `==`"),
        when("E002", "«user_id» == \"a\"", "`last.user_id`"),
        when("E002", "«lsat».score > 1", "`last`"),
        when("E002", "«now» > last.ts", "`now(...)`"),
        when("E003", "last.«usr_id» == \"a\"", "`user_id`"),
        when("E003", "last.geo.«contry» == \"a\"", "`country`"),
        when("E005", "«last.score» && true", "has(...)"),
        when("E005", "last.type == «\"EXPROT\"»", "`EXPORT`"),
        when("E005", "last.type == «\"other\"»", "LOGIN_OK、LOGIN_FAIL"),
        when("E005", "«last.type == 3»", "int(...)"),
        when("E005", "«last.user_id + 1» == \"a1\"", "string(...)"),
        when("E005", "«last.ts > \"2026-01-01\"»", "timestamp("),
        when("E005", "«last.elapsed > 5»", "`30m`"),
        when("E005", "«now() - 5» > last.ts", "`30m`"),
        when("E005", "«1h + now()» > now()", "把時間點寫在左邊"),
        when("E005", "«last.score % last.bytes_out» == 1", "int(...)"),
        when("E005", "«prev > 3»", ".count()"),
        when("E005", "«last.geo == last.geo»", "欄位"),
        when("E005", "prev.«score» > 1", "prev.any(x, x.score"),
        when("E005", "last.params.«utm» == \"\"", "[\"utm\"]"),
        when("E005", "prev.«sum»() > 1", "`xs.sum(x, 值)`"),
        when("E005", "last.user_id in «\"abc\"»", "contains(s, sub)"),
        when("E005", "«last.user_id»[0] == \"a\"", "substring(s, start, len)"),
        when("E005", "«[]».count() == 0", ""),
        when("E005", "[1, «\"a\"»].count() == 2", ""),
        when("E006", "«lowr»(last.user_id) == \"a\"", "`lower`"),
        when("E006", "«count»(prev) > 1", "prev.count(...)"),
        when("E006", "last.score.«has»()", "has(last.score)"),
        when("E007", "«concat»(\"a\") == \"a\"", "concat(string, string, string...)"),
        when("E007", "prev.«count»(p) > 1", "count("),
        when("E007", "has(«1 + 1»)", "has(last.score)"),
        when("E007", "int(«last.ts») > 1", ""),
        when("E008", "matches(last.user_id, «\"a(b\"»)", ""),
        when("E008", "prev[«-1»].score > 1", ".last()"),
        when("E008", "bucket(last.score, [1], «[\"a\"]») == \"a\"", ""),
        when("E008", "date(last.ts, «\"Asia/Taipe\"») == now()", ""),
        when("E008", "format(last.ts, «\"%\"») == \"\"", ""),
        when("E008", "date_add(now(), 1, «\"days\"») > now()", ""),
        when("E008", "timestamp(«\"2026-01-01\"») > now()", ""),
        when("E008", "prev.tail(«-1»).count() > 0", ""),
        when("E005", "prev.busiest(p, «p.score», 1h).count() > 0", ""),
        when("E005", "prev.«busiest»(1h).count() > 0", "xs.busiest(x, 時間, 時長)"),
        when("E005", "prev.busiest(p, p.ts, «60»).count() > 0", ""),
        when("E007", "prev.«busiest»(p, p.ts).count() > 0", "xs.busiest(x, 時間, 時長)"),
        when("E008", "prev.busiest(p, p.ts, «-1h»).count() > 0", ""),
        when("E009", "prev.any(p, records.any(«p», true))", "換一個參數名稱"),
        when("E009", "prev.any(«last», true)", ""),
        when("E014", "«msg».score > 1", "lambda"),
        when("E014", "«last.score»", ""),
        when("E015", "last.company_id == «$company_id»", "last.company_id"),
        when("E015", "last.note «??» \"x\" == \"\"", "has(x) ? x : 預設值"),
        when("E015", "last.note == «null»", "has("),
        when("E015", "«if»(true, 1, 2) > 1", "?"),
        when("E015", "«let» x", "let"),
        part("E009", "let.last", "«»1", "不是保留字", ("let", json!({ "last": "1" }))),
        part("E009", "emit.a-b", "«»1", "英文字母", ("emit", json!({ "a-b": "1" }))),
        part("E010", "let.a", "«»b + 1", "", ("let", json!({ "a": "b + 1", "b": "a + 1" }))),
        part("E010", "emit.a", "«»a", "", ("emit", json!({ "a": "a" }))),
        part("E011", "message", "«»", "`acme.Order`", ("message", json!("acme.Odrer"))),
        part("E012", "rule", "«»", "", ("id", json!(" "))),
        part("E014", "group_by[0]", "«last».user_id", "`msg`", ("group_by", json!("last.user_id"))),
        part("E014", "group_by[1]", "«msg.geo»", "", ("group_by", json!(["msg.type", "msg.geo"]))),
        part("E014", "emit.x", "«last.geo»", "", ("emit", json!({ "x": "last.geo" }))),
        part("E014", "evidence", "«last.geo»", "`last`", ("evidence", json!("last.geo"))),
        part("E013", "let.a32", "«a31 + 1»", "減少 `let`", ("let", Json::Object(chain))),
    ];

    // 沒寫 `message` 的規則，缺的欄位在各型別的型別不同
    let field = |ty| vec![FieldDef::new("x", 1, ty)];
    let conflict = Schema::builder()
        .message("t.A", field(Type::String))
        .message("t.B", field(Type::Int))
        .message("t.C", vec![])
        .root("t.A")
        .root("t.B")
        .root("t.C");
    cases.push(Case {
        rules: json!([{ "id": "r", "when": "has(last.x)" }]),
        schema: conflict.build().unwrap(),
        ..when("E004", "has(last.«x»)", "寫明 `message`")
    });
    // 所有型別都沒有的欄位，建議的名稱可以來自任何型別
    cases.push(Case {
        rules: json!([{ "id": "r", "when": "last.contry == \"TW\"" }]),
        ..when("E003", "last.«contry» == \"TW\"", "`country`")
    });
    let same = json!({ "id": "r", "when": "true" });
    cases.push(Case {
        rules: json!([same, same]),
        ..part("E012", "rule", "«»", "", ("id", json!("r")))
    });
    cases.push(Case {
        rules: json!([{ "id": "r", "message": "acme.AuditEvent", "let": { "n": "1" },
            "when": "n > 0", "emit": { "n": "2" } }]),
        ..part("E009", "emit.n", "«»2", "`n: n`", ("id", json!("r")))
    });
    cases.push(Case {
        rules: json!([{ "id": "r", "message": "acme.AuditEvent", "when": "x > 0",
            "emit": { "x": "1" } }]),
        ..when("E014", "«x» > 0", "請放在 `let`")
    });
    // 編譯期上限
    cases.push(when("E013", &format!("«»true // {}", "x".repeat(65536)), ""));
    cases.push(when("E013", &format!("!«{}true»", "!".repeat(64)), "拆成另一條規則"));
    cases
}

fn compile(case: &Case) -> Vec<CompileError> {
    let strip = |text: String| text.replace(['«', '»'], "");
    let json: Json = serde_json::from_str(&strip(case.rules.to_string())).unwrap();
    let env = Env::builder().schema(case.schema.clone()).build().unwrap();
    match env.compile(rules(json)) {
        Ok(_) => Vec::new(),
        Err(errors) => errors.iter().cloned().collect(),
    }
}

#[test]
fn positions_and_suggestions() {
    let mut wrong = Vec::new();
    for case in cases() {
        let (before, rest) = case.source.split_once('«').unwrap();
        let (marked, _) = rest.split_once('»').unwrap();
        let line = before.matches('\n').count() + 1;
        let column = before.rsplit('\n').next().unwrap().chars().count() + 1;
        let expected = format!("{} {} {line}:{column} `{marked}`", case.code, case.section);

        let source = case.source.replace(['«', '»'], "");
        let errors = compile(&case);
        let actual: Vec<_> = errors
            .iter()
            .map(|e| {
                let marked = source.get(e.span.clone()).unwrap_or("?");
                format!("{:?} {} {}:{} `{marked}`", e.code, e.section, e.line, e.column)
            })
            .collect();
        let help = errors.first().and_then(|e| e.help.as_deref()).unwrap_or_default();
        let helps = if case.help.is_empty() { help.is_empty() } else { help.contains(case.help) };
        if actual != [expected.as_str()] || !helps {
            let source: String = source.chars().take(60).collect();
            wrong.push(format!(
                "{source}\n  預期 {expected}（{}）\n  得到 {actual:?}（{help}）",
                case.help
            ));
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

/// 由原始碼列出所有代碼，新增代碼卻沒有案例或沒寫進文件就會失敗。
#[test]
fn every_code_has_a_case() {
    let variants: BTreeSet<_> = include_str!("../src/error.rs")
        .lines()
        .filter_map(|line| line.strip_prefix("    E")?.strip_suffix(','))
        .filter(|rest| rest.chars().all(|c| c.is_ascii_digit()))
        .map(|number| format!("E{number}"))
        .collect();
    assert_eq!(variants.len(), 15);
    let covered: BTreeSet<_> = cases().iter().map(|case| case.code.to_owned()).collect();
    assert_eq!(covered, variants);
    for document in [include_str!("../docs/DESIGN.md"), include_str!("../docs/LANGUAGE.md")] {
        let documented: BTreeSet<_> = document
            .lines()
            .filter_map(|line| line.strip_prefix("| E")?.split_once(' '))
            .filter(|(number, _)| number.chars().all(|c| c.is_ascii_digit()))
            .map(|(number, _)| format!("E{number}"))
            .collect();
        assert_eq!(documented, variants);
    }
}

/// 設計文件 §12.1 的範例就是實際輸出。
#[test]
fn rendered_example() {
    let env = Env::builder().schema(schema()).build().unwrap();
    let rule =
        json!([{ "id": "big-spender", "message": "acme.Order", "when": "last.amout > 1000" }]);
    let text = env.compile(rules(rule)).unwrap_err().to_string();
    let design = include_str!("../docs/DESIGN.md");
    assert!(design.contains(&format!("```text\n{text}```")), "{text}");
}
