//! 內建函數的語意表。

use jiff::{Timestamp, tz::TimeZone};

use super::{
    CallCx, Function,
    registry::{COLLECTION_METHODS, Registry, SPECIAL_FORMS},
    time,
};
use crate::{
    check::rule::tests::errors,
    env::Limits,
    error::{ErrorCode, RuleErrorKind},
    eval::tests::evaluate,
    record::testing::TestRecord,
    value::Value,
};

/// 值不是常數的欄位：`user_id`、`note`、`company_id`、`score`、`bytes_out`。
fn batch() -> [TestRecord; 1] {
    [TestRecord::new("acme.AuditEvent")
        .with("company_id", "Asia/Taipei")
        .with("user_id", "  Ab,中文,é ")
        .with("score", -3)
        .with("bytes_out", 1_700_000_000_u64)
        .with("ts", "2026-03-01T17:30:45.678Z")
        .with("elapsed", jiff::SignedDuration::from_millis(-1500))]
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

/// 每個運算式都是 E008，而且標在指定的參數上。
#[track_caller]
fn rejected(cases: &[(&str, &str)]) {
    for (source, marked) in cases {
        assert_eq!(errors(source), [(ErrorCode::E008, *marked)], "{source}");
    }
}

fn failed(message: &str) -> RuleErrorKind {
    RuleErrorKind::Function(message.into())
}

#[test]
fn strings() {
    table(&[
        ("last.user_id.contains(\"中\")", "true"),
        ("contains(\"abc\", \"\")", "true"),
        ("contains(\"abc\", \"B\")", "false"),
        ("[starts_with(\"abc\", \"ab\"), starts_with(\"abc\", \"bc\")]", "[true,false]"),
        ("[ends_with(\"abc\", \"bc\"), ends_with(\"abc\", \"ab\")]", "[true,false]"),
        ("[lower(\"ÀB中\"), upper(\"straße\")]", "[\"àb中\",\"STRASSE\"]"),
        ("last.user_id.trim()", "\"Ab,中文,é\""),
        ("trim(\"\\t a b\\n\")", "\"a b\""),
        ("replace(\"a.b.c\", \".\", \"\")", "\"abc\""),
        ("replace(\"aaa\", \"aa\", \"b\")", "\"ba\""),
        ("replace(\"abc\", \"x\", \"y\")", "\"abc\""),
        ("split(\"a,,b,\", \",\")", "[\"a\",\"\",\"b\",\"\"]"),
        ("split(\"\", \",\")", "[\"\"]"),
        ("last.user_id.trim().split(\",\")[1]", "\"中文\""),
        ("concat(\"a\", \"b\")", "\"ab\""),
        ("concat(last.company_id, \"/\", string(last.score))", "\"Asia/Taipei/-3\""),
    ]);
    rejected(&[("split(last.note, \"\")", "\"\""), ("replace(last.note, \"\", \"x\")", "\"\"")]);
    fails(&[
        ("split(\"a\", last.note)", failed("separator is empty")),
        ("replace(\"a\", last.note, \"x\")", failed("text to replace is empty")),
    ]);
    assert_eq!(errors("concat(\"a\")"), [(ErrorCode::E007, "concat")]);
}

#[test]
fn substrings() {
    table(&[
        ("substring(\"héllo中文\", 1, 2)", "\"él\""),
        ("substring(\"héllo中文\", 5)", "\"中文\""),
        ("substring(\"héllo中文\", -2)", "\"中文\""),
        ("substring(\"héllo中文\", -2, 1)", "\"中\""),
        ("substring(\"abc\", 0)", "\"abc\""),
        ("substring(\"abc\", 3)", "\"\""),
        ("substring(\"abc\", 99, 1)", "\"\""),
        ("substring(\"abc\", 1, 99)", "\"bc\""),
        // 起點先收斂到開頭，長度再從那裡算
        ("substring(\"abc\", -99, 2)", "\"ab\""),
        ("substring(\"abc\", 1, 0)", "\"\""),
        ("substring(\"abc\", 1, -1)", "\"\""),
        ("substring(\"\", -1)", "\"\""),
        ("substring(\"abc\", -9223372036854775808, 9223372036854775807)", "\"abc\""),
        ("last.user_id.substring(2, 2)", "\"Ab\""),
    ]);
}

#[test]
fn regexes() {
    table(&[
        ("matches(\"order-1234\", r\"\\d{4}\")", "true"),
        ("matches(\"order-1234\", r\"^\\d{4}$\")", "false"),
        ("last.user_id.matches(r\"\\p{Han}+\")", "true"),
        ("matches(\"ABC\", \"(?i)abc\")", "true"),
        ("matches(\"\", \"\")", "true"),
    ]);
    rejected(&[
        ("matches(last.note, \"a(b\")", "\"a(b\""),
        ("matches(last.note, last.user_id)", "last.user_id"),
        ("matches(last.note, r\"\\w{1000}\")", "r\"\\w{1000}\""),
        // 不支援會讓時間失控的語法
        ("matches(last.note, r\"(a)\\1\")", "r\"(a)\\1\""),
    ]);
}

#[test]
fn string_limits() {
    let limits = Limits { max_string_len: 10, ..Limits::default() };
    let run = |source| evaluate(source, &batch(), &limits);
    assert_eq!(run("replace(\"aaaaa\", \"a\", \"bb\")").unwrap(), "\"bbbbbbbbbb\"");
    assert_eq!(run("concat(\"12345\", \"67890\")").unwrap(), "\"1234567890\"");
    for source in [
        "replace(\"aaaaaa\", \"a\", \"bb\")",
        "concat(\"12345\", \"67890\", \"1\")",
        "format(now(), \"%Y-%m-%d %H\")",
    ] {
        assert_eq!(run(source).unwrap_err(), RuleErrorKind::StringLimit, "{source}");
    }
}

#[test]
fn time_parts() {
    // 2026-03-01T17:30:45.678Z 是週日，台北已經是 3 月 2 日週一 01:30
    table(&[
        ("date(last.ts)", "\"2026-03-01T00:00:00Z\""),
        ("last.ts.date(\"Asia/Taipei\")", "\"2026-03-01T16:00:00Z\""),
        ("date(last.ts, last.company_id)", "\"2026-03-01T16:00:00Z\""),
        ("date(timestamp(\"2026-01-14T23:59:00Z\"), \"Asia/Taipei\")", "\"2026-01-14T16:00:00Z\""),
        ("[year(last.ts), month(last.ts), day(last.ts), hour(last.ts)]", "[2026,3,1,17]"),
        ("[day(last.ts, \"Asia/Taipei\"), hour(last.ts, \"Asia/Taipei\")]", "[2,1]"),
        ("[weekday(last.ts), weekday(last.ts, \"Asia/Taipei\")]", "[7,1]"),
        ("format(last.ts, \"%Y-%m-%d\")", "\"2026-03-01\""),
        ("last.ts.format(\"%F %T %z\", \"Asia/Taipei\")", "\"2026-03-02 01:30:45 +0800\""),
        ("date(last.ts) == timestamp(\"2026-03-01T00:00:00Z\")", "true"),
    ]);
    rejected(&[
        ("date(last.ts, \"Asia/Taipe\")", "\"Asia/Taipe\""),
        ("format(last.ts, \"%\")", "\"%\""),
        ("format(last.ts, last.note)", "last.note"),
        ("format(last.ts, \"%F\", \"nope\")", "\"nope\""),
    ]);
    fails(&[("hour(last.ts, last.user_id)", failed("unknown time zone"))]);
    assert_eq!(errors("date(last.note)"), [(ErrorCode::E007, "date")]);
}

/// 沒寫時區時，使用求值時指定的時區。
#[test]
fn default_time_zone() {
    let cx = CallCx {
        now: Timestamp::UNIX_EPOCH,
        tz: &TimeZone::get("Asia/Taipei").unwrap(),
        max_string_len: 1024,
    };
    let time = Value::Timestamp("2026-01-14T23:59:00Z".parse().unwrap());
    let functions = time::all();
    let date = functions.iter().find(|f| &*f.signature().name == "date").unwrap();
    let date = date.specialize(&[None]).unwrap().unwrap();
    let Value::Timestamp(start) = date.call(&cx, &[time]).unwrap() else { panic!("not a time") };
    assert_eq!(start.to_string(), "2026-01-14T16:00:00Z");
}

#[test]
fn epochs() {
    table(&[
        ("now()", "\"2026-03-01T12:00:00Z\""),
        ("timestamp(\"2026-03-01T08:00:00+08:00\")", "\"2026-03-01T00:00:00Z\""),
        ("from_seconds(0)", "\"1970-01-01T00:00:00Z\""),
        ("from_seconds(last.bytes_out)", "\"2023-11-14T22:13:20Z\""),
        ("from_millis(-1500)", "\"1969-12-31T23:59:58.5Z\""),
        ("[to_millis(from_millis(-1500)), to_millis(last.ts)]", "[-1500,1772386245678]"),
        ("total_seconds(last.elapsed)", "-1.5"),
        ("total_seconds(now() - from_seconds(0)) / 86400", "20513.5"),
    ]);
    rejected(&[
        ("timestamp(\"2026-03-01\")", "\"2026-03-01\""),
        ("timestamp(\"2026-02-30T00:00:00Z\")", "\"2026-02-30T00:00:00Z\""),
    ]);
    fails(&[
        ("from_seconds(9223372036854775807)", RuleErrorKind::Overflow),
        ("from_millis(18446744073709551615)", RuleErrorKind::Overflow),
        (
            "timestamp(last.note)",
            RuleErrorKind::Conversion("string is not a valid RFC 3339 timestamp".into()),
        ),
    ]);
}

#[test]
fn calendar_arithmetic() {
    let ny = "\"America/New_York\"";
    let check = |source: &str, expected: &str| {
        let source = source.replace("NY", ny);
        assert_eq!(evaluate(&source, &batch(), &Limits::default()).unwrap(), expected, "{source}");
    };
    // 紐約 2026-03-08 凌晨進入夏令時間，那天只有 23 小時
    let day = "date(timestamp(\"2026-03-09T12:00:00Z\"), NY)";
    let before = "date(timestamp(\"2026-03-08T12:00:00Z\"), NY)";
    let local = |time: &str| format!("format({time}, \"%F %R\", NY)");
    check(&local(&format!("{day} - 7d")), "\"2026-03-01 23:00\"");
    check(&local(&format!("date_add({day}, -7, \"day\", NY)")), "\"2026-03-02 00:00\"");
    check(&local(&format!("date_add({day}, -1, \"week\", NY)")), "\"2026-03-02 00:00\"");
    check(&format!("date_diff({day}, {before}, \"day\", NY)"), "1");
    check(&format!("date_diff({before}, {day}, \"day\", NY)"), "-1");
    check(&format!("date_diff({day}, {before}, \"hour\", NY)"), "23");
    // 預設時區是 UTC，那裡不滿一天
    check(&format!("date_diff({day}, {before}, \"day\")"), "0");

    table(&[
        // 月底收斂到該月最後一天
        ("date_add(timestamp(\"2026-01-31T10:00:00Z\"), 1, \"month\")", "\"2026-02-28T10:00:00Z\""),
        ("date_add(timestamp(\"2024-02-29T00:00:00Z\"), 1, \"year\")", "\"2025-02-28T00:00:00Z\""),
        ("date_add(now(), -90, \"minute\")", "\"2026-03-01T10:30:00Z\""),
        (
            "[date_add(now(), 1, \"second\"), date_add(now(), 1, \"hour\")]",
            "[\"2026-03-01T12:00:01Z\",\"2026-03-01T13:00:00Z\"]",
        ),
        // 捨去小數，正負都往零靠
        ("date_diff(now(), now() - 119m, \"hour\")", "1"),
        ("date_diff(now() - 119m, now(), \"hour\")", "-1"),
        ("date_diff(now(), now() - 119m, \"minute\")", "119"),
        ("date_diff(now(), now() - 1500ms, \"second\")", "1"),
        ("date_diff(now(), now() - 13d, \"week\")", "1"),
        ("date_diff(now(), timestamp(\"2025-12-02T00:00:00Z\"), \"month\")", "2"),
        ("date_diff(now(), timestamp(\"2020-03-01T12:00:01Z\"), \"year\")", "5"),
        ("date_diff(now(), now(), \"day\")", "0"),
    ]);
    rejected(&[
        ("date_add(now(), 1, \"days\")", "\"days\""),
        ("date_diff(now(), now(), last.note)", "last.note"),
        ("date_diff(now(), now(), \"day\", \"nope\")", "\"nope\""),
    ]);
    fails(&[
        ("date_add(now(), 9223372036854775807, \"day\")", RuleErrorKind::Overflow),
        ("date_add(now(), 9000, \"year\")", RuleErrorKind::Overflow),
    ]);
}

#[test]
fn math() {
    table(&[
        ("[abs(last.score), abs(4)]", "[3,4]"),
        ("abs(last.bytes_out)", "1700000000"),
        ("abs(-1.5)", "1.5"),
        ("abs(last.elapsed)", "\"PT1.5S\""),
        ("[round(2.5), round(-2.5), round(2.4)]", "[3.0,-3.0,2.0]"),
        ("[round(1.005, 2), round(2.345, 1), round(1234.5, 0)]", "[1.0,2.3,1235.0]"),
        ("[round(1e300, 15), round(0.1, 15)]", "[1e+300,0.1]"),
        ("round(123456789.123456789, 15) == 123456789.123456789", "true"),
        ("round(last.score)", "-3.0"),
        ("[ceil(1.2), floor(1.8), ceil(-1.2), floor(-1.2)]", "[2.0,1.0,-1.0,-2.0]"),
        ("[sqrt(9), pow(2, 10), pow(4, 0.5), exp(0)]", "[3.0,1024.0,2.0,1.0]"),
        ("[log(1), log(8, 2), log(1000, 10), log(81, 3)]", "[0.0,3.0,3.0,4.0]"),
    ]);
    rejected(&[
        ("round(1.5, 16)", "16"),
        ("round(1.5, -1)", "-1"),
        ("round(1.5, last.score)", "last.score"),
    ]);
    fails(&[
        ("abs(-9223372036854775808)", RuleErrorKind::Overflow),
        ("sqrt(-1)", RuleErrorKind::NonFinite),
        ("log(0)", RuleErrorKind::NonFinite),
        ("log(-1)", RuleErrorKind::NonFinite),
        ("log(5, 1)", RuleErrorKind::NonFinite),
        ("exp(1000)", RuleErrorKind::NonFinite),
        ("pow(0, -1)", RuleErrorKind::NonFinite),
        ("pow(-8, 0.5)", RuleErrorKind::NonFinite),
    ]);
}

#[test]
fn buckets() {
    let labels = "[100, 500], [\"low\", \"mid\", \"high\"]";
    for (value, expected) in [
        ("-1", "low"),
        ("99.99", "low"),
        ("100", "mid"),
        ("499", "mid"),
        ("500", "high"),
        ("1e300", "high"),
        ("last.score", "low"),
        ("last.bytes_out", "high"),
    ] {
        let source = format!("bucket({value}, {labels})");
        let actual = evaluate(&source, &batch(), &Limits::default());
        assert_eq!(actual.unwrap(), format!("\"{expected}\""), "{source}");
    }
    table(&[("bucket(1, [], [\"all\"])", "\"all\"")]);
    rejected(&[
        ("bucket(1, [5, 1], [\"a\", \"b\", \"c\"])", "[5, 1]"),
        ("bucket(1, [5, 5], [\"a\", \"b\", \"c\"])", "[5, 5]"),
        ("bucket(1, [1, 5], [\"a\", \"b\"])", "[\"a\", \"b\"]"),
        ("bucket(1, [last.score], [\"a\", \"b\"])", "[last.score]"),
        ("bucket(1, [1], [\"a\", last.note])", "[\"a\", last.note]"),
    ]);
    let nan = [TestRecord::new("acme.Order").with("amount", f64::NAN)];
    let error = evaluate("bucket(last.amount, [1], [\"a\", \"b\"])", &nan, &Limits::default());
    assert_eq!(error.unwrap_err(), failed("value is not a number"));
}

/// 新增函數卻沒有在 `tests/semantics.rs` 寫出預期結果，或沒寫進設計文件與語言手冊，就會失敗。
#[test]
fn every_function_has_a_semantics_case() {
    let registry = Registry::with_builtins().unwrap();
    let mut names: Vec<_> = registry.names().collect();
    names.extend(SPECIAL_FORMS);
    names.extend(COLLECTION_METHODS);
    names.sort_unstable();

    let tests = include_str!("../../tests/semantics.rs");
    // 只看運算式，不看測試本身的 Rust 程式
    let expressions: Vec<_> =
        tests.lines().map(str::trim).filter(|line| line.starts_with(['(', '"'])).collect();
    let expressions = expressions.join("\n");
    let design = include_str!("../../docs/DESIGN.md");
    let chapters = &design[design.find("## 8. ").unwrap()..design.find("## 10. ").unwrap()];
    let uses = |text: &str, name: &str| {
        let call = regex::Regex::new(&format!(r"\b{name}\(")).unwrap();
        call.is_match(text)
    };
    let untested: Vec<_> = names.iter().filter(|name| !uses(&expressions, name)).collect();
    assert!(untested.is_empty(), "沒有語意測試：{untested:?}");
    // `year` `month` `day` `hour` 寫在同一格，沒有括號
    let listed = |name: &str| uses(chapters, name) || chapters.contains(&format!("`{name}`"));
    let undocumented: Vec<_> =
        names.iter().filter(|name| **name != "has" && !listed(name)).collect();
    assert!(undocumented.is_empty(), "沒寫進設計文件：{undocumented:?}");
    // 手冊的範例由 `tests/docs.rs` 執行，每行都有 `// 結果`
    let manual = include_str!("../../docs/LANGUAGE.md");
    let examples: Vec<_> = manual.lines().filter(|line| line.contains(" // ")).collect();
    let examples = examples.join("\n");
    let missing: Vec<_> = names.iter().filter(|name| !uses(&examples, name)).collect();
    assert!(missing.is_empty(), "語言手冊沒有範例：{missing:?}");
}
