//! 說明規則為什麼命中或沒命中。
#![allow(clippy::unwrap_used, clippy::panic)]

mod common;

use common::{audit, options, order, ping, rules, schema};
use proptest::prelude::*;
use prost_reflect::DynamicMessage;
use protorule::{
    Aggregate, CallCx, Engine, Env, EvalError, ExplainNode, Explanation, FunctionError, Limits,
    NodeResult, Outcome, Section, Signature, Type, Value,
};
use serde_json::json;

fn engine(json: serde_json::Value) -> Engine {
    Engine::new(Env::builder().schema(schema()).build().unwrap(), rules(json)).unwrap()
}

/// `acme.AuditEvent` 上只有 `when` 的規則。
fn explain(when: &str, batch: &[DynamicMessage]) -> Explanation {
    let engine = engine(json!([{ "id": "r", "message": "acme.AuditEvent", "when": when }]));
    engine.explain("r", batch, &options()).unwrap()
}

fn scores(count: i32) -> Vec<DynamicMessage> {
    (0..count).map(|score| audit(&format!(r#"{{"score": {score}}}"#))).collect()
}

#[track_caller]
fn assert_text(explanation: &Explanation, expected: &str) {
    assert_eq!(explanation.to_string(), expected.trim_start_matches('\n'));
}

/// 設計文件 §16 的範例就是實際輸出。
#[test]
fn design_example() {
    let source = std::fs::read_to_string(format!("{}/rules.json", common::FIXTURES)).unwrap();
    let engine = engine(serde_json::from_str(&source).unwrap());
    let event = |kind: &str, time: &str| {
        audit(&json!({ "userId": "u-42", "type": kind, "ts": time }).to_string())
    };
    let batch = [
        event("LOGIN_FAIL", "2026-03-01T10:30:00Z"),
        event("LOGIN_OK", "2026-03-01T11:20:00Z"),
        event("LOGIN_FAIL", "2026-03-01T11:30:00Z"),
        event("EXPORT", "2026-03-01T11:40:00Z"),
    ];
    let text = engine.explain("export-after-fails", &batch, &options()).unwrap().to_string();
    let design = include_str!("../docs/DESIGN.md");
    assert!(design.contains(&format!("```text\n{text}```")), "{text}");
}

#[test]
fn short_circuit_and_branches() {
    let batch = [audit(r#"{"score": 2, "userId": "u"}"#)];
    assert_text(
        &explain("last.score > 5 && last.user_id == \"u\" && (1 / 0 > 0 || true)", &batch),
        r#"
r: MISS
when: last.score > 5 && last.user_id == "u" && (1 / 0 > 0 || true) → false
  last.score > 5 → false
    last.score → 2
  last.user_id == "u"（沒有求值）
  (1 / 0 > 0 || true)（沒有求值）
"#,
    );
    // 沒走到的分支依書寫順序排列
    for (condition, taken) in [("==", "last.score"), ("!=", "-last.score")] {
        let source = format!("(last.score {condition} 2 ? last.score : -last.score) > 0");
        let explanation = explain(&source, &batch);
        let branches = &explanation.sections[0].root.children[0].children[1..];
        let shown: Vec<_> = branches.iter().map(|node| &*node.source).collect();
        assert_eq!(shown, ["last.score", "-last.score"]);
        for node in branches {
            assert_eq!(node.result == NodeResult::Skipped, node.source != taken, "{source}");
        }
    }
}

#[test]
fn errors_are_shown_where_they_happen() {
    let engine = engine(json!([{
        "id": "r", "message": "acme.AuditEvent", "group_by": "10 % msg.score == 0",
        "let": { "ratio": "10 / (last.score - 2)", "unused": "1 / 0" },
        "when": "last.score == 2 || prev.count() > 0",
        "emit": { "x": "ratio + 1 > 0 && true" },
    }]));
    let run = |batch: &[DynamicMessage]| engine.explain("r", batch, &options()).unwrap();
    assert_text(
        &run(&scores(3)),
        r"
r: ERROR
let.ratio 第 1 行第 1 欄：division by zero
when: last.score == 2 || prev.count() > 0 → true
  last.score == 2 → true
    last.score → 2
  prev.count() > 0（沒有求值）
emit.x: ratio + 1 > 0 && true（內層出錯）
  ratio + 1 > 0（內層出錯）
    ratio + 1（內層出錯）
      ratio（內層出錯）
let.ratio: 10 / (last.score - 2) → 錯誤：division by zero
  (last.score - 2) → 0
    last.score → 2
",
    );
    // 分組時每筆都要求值，只顯示最後一筆與出錯的那筆
    let batch: Vec<_> = [2, 5, 1, 0, 3, 4].iter().map(|n| scores(n + 1).pop().unwrap()).collect();
    assert_text(
        &run(&batch),
        r"
r: ERROR
group_by[0] 第 1 行第 1 欄：division by zero
when: last.score == 2 || prev.count() > 0（內層出錯）
  last.score == 2 → false
    last.score → 4
  prev.count() > 0（內層出錯）
    prev.count()（內層出錯）
      prev（內層出錯）
group_by[0]（msg = #5）: 10 % msg.score == 0 → false
  10 % msg.score → 2
    msg.score → 4
group_by[0]（msg = #3）: 10 % msg.score == 0（內層出錯）
  10 % msg.score → 錯誤：division by zero
    msg.score → 0
",
    );
}

#[test]
fn elements_are_limited() {
    let batch = scores(15);
    let scan = |when: &str| {
        let explanation = explain(when, &batch);
        let root = explanation.sections.into_iter().next().unwrap().root;
        let node = if root.scan.is_some() { root } else { root.children[0].clone() };
        let elements: Vec<_> =
            node.children.iter().filter_map(|child| child.element.clone()).collect();
        let scan = node.scan.unwrap();
        (scan.visited, scan.matched, scan.omitted, elements)
    };
    let first: Vec<_> = (0..10).map(|index| format!("r = #{index}")).collect();
    let with = |more: &[&str]| -> Vec<_> {
        first.iter().cloned().chain(more.iter().map(|&more| more.to_owned())).collect()
    };
    assert_eq!(scan("records.count(r, r.score > 3) > 0"), (15, Some(11), 5, first.clone()));
    assert_eq!(scan("records.max(r, r.score) > 0"), (15, None, 5, first.clone()));
    // 決定答案的元素即使排在後面也會列出
    assert_eq!(scan("records.any(r, r.score == 12)"), (13, Some(1), 2, with(&["r = #12"])));
    assert_eq!(scan("records.all(r, r.score != 12)"), (13, Some(12), 2, with(&["r = #12"])));
    // 出錯的元素也是
    let error = "records.count(r, 1 % (r.score - 11) == 0) > 0";
    assert_eq!(scan(error), (12, Some(1), 1, with(&["r = #11"])));

    // 多層 lambda 相乘也有上限
    let nested =
        "records.all(a, records.all(b, records.all(c, records.count(d, d.score > a.score) >= 0)))";
    let mut elements = 0;
    let explanation = explain(nested, &batch);
    let root = &explanation.sections[0].root;
    walk(root, &mut |node| elements += usize::from(node.element.is_some()));
    assert_eq!(elements, 1000);
    // 名額由外層先佔，不會因為內層用完而整份空白
    assert_eq!(root.children[0].element.as_deref(), Some("a = #0"));
}

/// 巢狀到上限的運算式，連同輸出都不會用完預設 2 MiB 的堆疊。
#[test]
fn deepest_expression() {
    let deepest = |build: &dyn Fn(usize) -> String| {
        let env = || Env::builder().schema(schema()).build().unwrap();
        let rule = |depth| {
            rules(json!([{ "id": "r", "message": "acme.AuditEvent", "when": build(depth) }]))
        };
        let depth = (1..200).take_while(|&depth| Engine::new(env(), rule(depth)).is_ok()).last();
        assert!(depth.unwrap() > 20, "{depth:?}");
        let explanation = explain(&build(depth.unwrap()), &scores(1));
        assert!(matches!(explanation.outcome, Outcome::Hit(_)), "{explanation}");
        assert!(serde_json::to_string(&explanation).unwrap().len() > 1000);
    };
    deepest(&|depth| format!("{}last.score >= 0{}", "(true && ".repeat(depth), ")".repeat(depth)));
    deepest(&|depth| {
        let open: String = (0..depth).map(|level| format!("records.any(r{level}, ")).collect();
        format!("{open}last.score == 0{}", ")".repeat(depth))
    });
}

#[test]
fn values_and_sources() {
    let batch = [audit(r#"{"score": 3, "type": 9, "geo": {"country": "TW"}, "bytesOut": "7"}"#)];
    let children = |when: &str| {
        let explanation = explain(when, &batch);
        let line = |node: &ExplainNode| match &node.result {
            NodeResult::Value(value) => format!("{} = {value}", node.source),
            other => format!("{} = {other:?}", node.source),
        };
        explanation.sections[0].root.children.iter().map(line).collect::<Vec<_>>().join("; ")
    };
    // 常數、`last` 與檢查器補上的轉型不列出
    assert_eq!(children("last.score > 2.5"), "last.score = 3");
    assert_eq!(children("last.bytes_out + 0.5 > last.score"), {
        "last.bytes_out + 0.5 = 7.5; last.score = 3"
    });
    assert_eq!(children("last.geo.country == \"TW\""), "last.geo.country = \"TW\"");
    assert_eq!(children("last.type == \"EXPORT\""), "last.type = 9");
    assert_eq!(children("[last.type].count() == 1"), "[last.type].count() = 1");
    assert_eq!(children("prev.first().score == 0"), "prev.first().score = 0");

    let explanation = explain("last.score > 1 // 說明\n    && last.note == \"a//b\"", &batch);
    assert_eq!(explanation.sections[0].root.source, "last.score > 1 && last.note == \"a//b\"");

    let long = format!("last.note != \"{}\"", "長".repeat(300));
    let explanation = explain(&long, &[audit(&json!({ "note": "值".repeat(300) }).to_string())]);
    let root = &explanation.sections[0].root;
    assert_eq!(root.source.chars().count(), 201);
    let NodeResult::Value(value) = &root.children[0].result else { panic!("{root:?}") };
    assert_eq!(value, &format!("\"{}\"…", "值".repeat(200)));
}

#[test]
fn definitions_have_their_own_section() {
    let engine = engine(json!([{
        "id": "r", "message": "acme.Order",
        "let": {
            "cheap": "last.items.filter(i, i.price < limit).count()",
            "limit": "last.amount / 10",
            "unused": "1 / 0",
        },
        "when": "cheap > 0 && cheap < 9",
    }]));
    let batch = [order(r#"{"amount": 50, "items": [{"price": 9}, {"price": 1}]}"#)];
    assert_text(
        &engine.explain("r", &batch, &options()).unwrap(),
        r"
r: HIT
when: cheap > 0 && cheap < 9 → true
  cheap > 0 → true
    cheap → 1
  cheap < 9 → true
    cheap → 1
let.limit: last.amount / 10 → 5.0
  last.amount → 50.0
let.cheap: last.items.filter(i, i.price < limit).count() → 1
  last.items.filter(i, i.price < limit) → [acme.Item]（走訪 2 個，1 個成立）
    last.items → [acme.Item, acme.Item]
    i = acme.Item[0] → false
      i.price → 9.0
      limit → 5.0
    i = acme.Item[1] → true
      i.price → 1.0
      limit → 5.0
",
    );
}

#[test]
fn rules_and_types() {
    let engine = engine(json!([
        { "id": "all", "when": "last.amount < 100" },
        { "id": "orders", "message": "acme.Order", "when": "true" },
    ]));
    let run = |id: &str, batch: &[DynamicMessage]| engine.explain(id, batch, &options());

    // 缺欄位讀成預設值，是意外命中的常見原因
    assert_text(
        &run("all", &[ping("{}")]).unwrap(),
        r"
all: HIT
when: last.amount < 100 → true
  last.amount → 0.0（這個型別沒有此欄位，讀成預設值）
",
    );
    let skipped = run("orders", &[ping("{}")]).unwrap();
    assert!(matches!(skipped.outcome, Outcome::Miss) && skipped.sections.is_empty());
    assert_text(&skipped, "orders: MISS\n這條規則不適用於這個 message type\n");
    assert_text(&run("orders", &[order("{}")]).unwrap(), "orders: HIT\nwhen: true → true\n");

    assert_eq!(run("nope", &[ping("{}")]).unwrap_err(), EvalError::UnknownRule("nope".into()));
    assert_eq!(run("all", &[]).unwrap_err(), EvalError::EmptyBatch);
}

#[test]
fn json_output() {
    let explanation = explain("prev.any(p, p.score > 0) && last.score > 9", &scores(2));
    assert_eq!(
        serde_json::to_value(&explanation).unwrap(),
        json!({
            "rule_id": "r",
            "outcome": "miss",
            "group": [0, 1],
            "sections": [{
                "section": "when",
                "root": {
                    "source": "prev.any(p, p.score > 0) && last.score > 9",
                    "result": { "value": "false" },
                    "children": [
                        {
                            "source": "prev.any(p, p.score > 0)",
                            "result": { "value": "false" },
                            "scan": { "visited": 1, "matched": 0, "omitted": 0 },
                            "children": [{
                                "source": "p.score > 0",
                                "element": "p = #0",
                                "result": { "value": "false" },
                                "children": [
                                    { "source": "p.score", "result": { "value": "0" } },
                                ],
                            }],
                        },
                        { "source": "last.score > 9", "result": "skipped" },
                    ],
                },
            }],
        })
    );
    let hit = serde_json::to_value(explain("true", &scores(1)).outcome).unwrap();
    assert_eq!(hit["hit"]["rule_id"], "r");
    let error = serde_json::to_value(explain("1 / 0 > 0", &scores(1)).outcome).unwrap();
    assert_eq!(error["error"]["kind"], "division_by_zero");
}

/// 遇到負數就失敗的加總。
struct Positive;

impl Aggregate for Positive {
    type State = f64;

    fn signature(&self) -> Signature {
        Signature::new("positive").overload([Type::Float], Type::Float)
    }

    fn init(&self, _: &CallCx<'_>, _: &[Value<'_>]) -> Result<f64, FunctionError> {
        Ok(0.0)
    }

    fn step(&self, total: &mut f64, item: Value<'_>) -> Result<(), FunctionError> {
        let Value::Float(item) = item else { unreachable!("checked by signature") };
        if item < 0.0 {
            return Err(FunctionError::Failed("negative".into()));
        }
        *total += item;
        Ok(())
    }

    fn finish(&self, total: f64) -> Result<Value<'static>, FunctionError> {
        Ok(Value::Float(total))
    }
}

#[test]
fn custom_aggregates() {
    let env = Env::builder().schema(schema()).aggregate(Positive).build().unwrap();
    let rule = |id: &str, when: &str| json!({ "id": id, "message": "acme.Order", "when": when });
    let engine = Engine::new(
        env,
        rules(json!([
            // int 轉成 float 是檢查器補上的，不當成 lambda 顯示
            rule("direct", "last.items.map(i, i.qty).positive() > 1"),
            rule("lambda", "last.items.positive(i, i.qty - 1) > 1"),
        ])),
    );
    let engine = engine.unwrap();
    let batch = [order(r#"{"items": [{"qty": 1}, {"qty": 0}]}"#)];
    let run = |id: &str| engine.explain(id, &batch, &options()).unwrap();
    assert_text(
        &run("direct"),
        r"
direct: MISS
when: last.items.map(i, i.qty).positive() > 1 → false
  last.items.map(i, i.qty).positive() → 1.0
    last.items.map(i, i.qty) → [1, 0]（走訪 2 個）
      last.items → [acme.Item, acme.Item]
      i = acme.Item[0] → 1
      i = acme.Item[1] → 0
",
    );
    // 聚合函數自己回報的錯誤標在呼叫上
    assert_text(
        &run("lambda"),
        r"
lambda: ERROR
when 第 1 行第 1 欄：function failed: negative
when: last.items.positive(i, i.qty - 1) > 1（內層出錯）
  last.items.positive(i, i.qty - 1) → 錯誤：function failed: negative（走訪 2 個）
    last.items → [acme.Item, acme.Item]
    i = acme.Item[0] → 0
      i.qty → 1
    i = acme.Item[1] → -1
      i.qty → 0
",
    );
}

/// 依序決定要產生哪一種運算式，用完之後一律選最簡單的。
struct Choices(std::vec::IntoIter<u8>);

impl Choices {
    fn pick(&mut self, count: u8) -> u8 {
        self.0.next().unwrap_or(0) % count
    }

    fn int(&mut self, var: &str, depth: usize) -> String {
        if depth == 0 {
            return match self.pick(5) {
                0 => format!("{var}.score"),
                1 => "prev.count()".into(),
                2 => "n".into(),
                other => (i32::from(other) - 3).to_string(),
            };
        }
        let (inner, next) = (format!("p{depth}"), depth - 1);
        match self.pick(8) {
            0 => self.int(var, 0),
            1 => format!("({} + {})", self.int(var, next), self.int(var, next)),
            2 => format!("({} - {})", self.int(var, next), self.int(var, next)),
            3 => format!("({} % {})", self.int(var, next), self.int(var, next)),
            4 => {
                let condition = self.condition(var, next);
                format!("({condition} ? {} : {})", self.int(var, next), self.int(var, next))
            }
            5 => format!("{}.count({inner}, {})", self.list(depth), self.condition(&inner, next)),
            6 => format!("{}.sum({inner}, {})", self.list(depth), self.int(&inner, next)),
            _ => format!("{}.map({inner}, {}).max()", self.list(depth), self.int(&inner, next)),
        }
    }

    fn condition(&mut self, var: &str, depth: usize) -> String {
        if depth == 0 {
            return match self.pick(4) {
                0 => format!("has({var}.score)"),
                1 => format!("{var}.type == \"EXPORT\""),
                2 => "true".into(),
                _ => format!("{var}.score > 0"),
            };
        }
        let (inner, next) = (format!("p{depth}"), depth - 1);
        match self.pick(8) {
            0 => self.condition(var, 0),
            1 => format!("({} && {})", self.condition(var, next), self.condition(var, next)),
            2 => format!("({} || {})", self.condition(var, next), self.condition(var, next)),
            3 => format!("!({})", self.condition(var, next)),
            4 => format!("{} < {}", self.int(var, next), self.int(var, next)),
            5 => format!("{} in [1, {}]", self.int(var, next), self.int(var, next)),
            6 => format!("{}.any({inner}, {})", self.list(depth), self.condition(&inner, next)),
            _ => format!("{}.all({inner}, {})", self.list(depth), self.condition(&inner, next)),
        }
    }

    fn list(&mut self, depth: usize) -> String {
        match self.pick(4) {
            0 => "records".into(),
            1 => "prev".into(),
            2 => "records.tail(2)".into(),
            _ => format!("records.filter(q{depth}, {})", self.condition(&format!("q{depth}"), 0)),
        }
    }

    fn rule(&mut self) -> serde_json::Value {
        let group_by = ["msg.user_id", "5 % msg.score", "msg.type"][usize::from(self.pick(3))];
        let evidence = ["records", "prev", "last"][usize::from(self.pick(3))];
        // `n` 引用自己是循環，改成引用另一個定義
        let n = self.int("last", 2);
        let words = n.split_inclusive(|c: char| !c.is_alphanumeric());
        let n: String = words
            .map(|word| match word.strip_prefix('n') {
                Some(rest) if rest.chars().all(|c| !c.is_alphanumeric()) => format!("m{rest}"),
                _ => word.to_owned(),
            })
            .collect();
        json!([{
            "id": "r", "message": "acme.AuditEvent", "group_by": group_by, "evidence": evidence,
            "let": { "n": n, "m": "last.score % 2" },
            "when": self.condition("last", 3),
            "emit": { "x": self.int("last", 3), "y": self.condition("last", 2) },
        }])
    }
}

fn walk<'n>(node: &'n ExplainNode, visit: &mut impl FnMut(&'n ExplainNode)) {
    visit(node);
    for child in &node.children {
        walk(child, visit);
    }
}

fn events() -> impl Strategy<Value = Vec<DynamicMessage>> {
    let event = (prop::option::of(-2..4), 0..2, 0..4).prop_map(|(score, user, kind)| {
        let user = format!("u{user}");
        audit(&json!({ "score": score, "userId": user, "type": kind }).to_string())
    });
    prop::collection::vec(event, 1..14)
}

proptest! {
    /// 結論與一般求值完全相同，包括步數上限；而且錯誤只標在一個地方。
    #[test]
    fn agrees_with_eval(
        choices in prop::collection::vec(any::<u8>(), 0..80),
        batch in events(),
        max_steps in prop_oneof![Just(1_000_000), 1..300_u64],
    ) {
        let rule = Choices(choices.into_iter()).rule();
        let mut limits = Limits::default();
        limits.max_steps = max_steps;
        let env = Env::builder().schema(schema()).limits(limits).build().unwrap();
        let engine = Engine::new(env, rules(rule.clone()))
            .unwrap_or_else(|errors| panic!("{rule:#}\n{errors}"));
        let result = engine.eval(&batch, &options()).unwrap();
        let explanation = engine.explain("r", &batch, &options()).unwrap();

        let mut errors = Vec::new();
        let mut aborted = 0;
        for section in &explanation.sections {
            walk(&section.root, &mut |node| {
                match &node.result {
                    NodeResult::Error(kind) => errors.push((section.section.clone(), kind.clone())),
                    NodeResult::Aborted => aborted += 1,
                    _ => {}
                }
                if let Some(scan) = node.scan {
                    let listed = node.children.iter().filter(|child| child.element.is_some());
                    assert_eq!(listed.count() + scan.omitted, scan.visited, "{explanation}");
                }
            });
        }
        let when = explanation.sections.iter().find(|section| section.section == Section::When);
        let when = &when.unwrap().root.result;
        let text = explanation.to_string();
        match &explanation.outcome {
            Outcome::Hit(hit) => {
                prop_assert_eq!(serde_json::to_string(hit).unwrap(), serde_json::to_string(&result.hits[0]).unwrap());
                prop_assert_eq!(when, &NodeResult::Value("true".into()));
                prop_assert_eq!((errors.len(), aborted), (0, 0), "{}", text);
            }
            Outcome::Miss => {
                prop_assert!(result.hits.is_empty() && result.errors.is_empty(), "{}", text);
                prop_assert_eq!(when, &NodeResult::Value("false".into()));
                prop_assert_eq!((errors.len(), aborted), (0, 0), "{}", text);
            }
            Outcome::Error(error) => {
                prop_assert_eq!(serde_json::to_string(error).unwrap(), serde_json::to_string(&result.errors[0]).unwrap());
                prop_assert_eq!(errors, vec![(error.section.clone(), error.kind.clone())]);
            }
            other => panic!("{other:?}"),
        }
    }
}
