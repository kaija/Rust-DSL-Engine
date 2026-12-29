//! 在求值的同時替換規則與 schema。
#![allow(clippy::unwrap_used, clippy::panic)]

mod common;

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, Sender, channel},
    },
    thread,
    time::{Duration, Instant},
};

use common::{
    audit, hit_ids, message_from, options, order, ping, pool_v2, rules, schema, schema_v2,
};
use prost_reflect::prost::Message;
use protorule::{
    CallCx, Engine, Env, ErrorCode, EvalError, Function, FunctionError, RuleErrorKind, Signature,
    Type, Value,
};
use serde_json::json;

fn engine(json: serde_json::Value) -> Engine {
    Engine::new(Env::builder().schema(schema()).build().unwrap(), rules(json)).unwrap()
}

#[test]
fn replaces_rules() {
    let engine = engine(json!([{ "id": "old", "when": "true" }]));
    let snapshot = engine.snapshot();
    let report = engine.reload(rules(json!([{ "id": "new", "when": "last.score == 0" }]))).unwrap();
    assert_eq!(
        serde_json::to_value(&report).unwrap(),
        json!({
            "version": 2,
            "rules": [{ "rule_id": "new", "applies_to": {
                "acme.AuditEvent": [], "acme.Order": ["score"], "acme.Ping": ["score"],
            } }],
        })
    );
    assert_eq!(engine.snapshot().report(), &report);

    let result = engine.eval(&[ping("{}")], &options()).unwrap();
    assert_eq!((result.version, hit_ids(&result)), (2, vec!["new"]));
    // 已經取得的快照不受影響
    let result = snapshot.eval(&[ping("{}")], &options()).unwrap();
    assert_eq!((result.version, hit_ids(&result)), (1, vec!["old"]));

    assert_eq!(engine.reload(Vec::new()).unwrap().version, 3);
    assert!(engine.eval(&[ping("{}")], &options()).unwrap().hits.is_empty());
}

#[test]
fn failed_reload_changes_nothing() {
    let engine = engine(json!([{ "id": "old", "when": "last.amount == 0" }]));
    let bad = || {
        rules(json!([
            { "id": "fine", "when": "true" },
            { "id": "typo", "when": "last.amout > 1" },
        ]))
    };
    let unchanged = || {
        // `amount` 只存在於舊 schema
        let result = engine.eval(&[order("{}")], &options()).unwrap();
        assert_eq!((result.version, hit_ids(&result)), (1, vec!["old"]));
    };
    let errors = engine.reload(bad()).unwrap_err();
    let found: Vec<_> = errors.iter().map(|error| (&*error.rule_id, error.code)).collect();
    assert_eq!(found, [("typo", ErrorCode::E003)]);
    unchanged();
    assert!(engine.reload_with(schema_v2(), bad()).is_err());
    unchanged();

    // 失敗的那幾次不佔用版本號，也沒有留下新的 schema
    let same = rules(json!([{ "id": "old", "when": "last.amount == 0" }]));
    assert_eq!(engine.reload(same).unwrap().version, 2);
}

#[test]
fn new_schema_adds_a_field() {
    let engine = engine(json!([{ "id": "old", "when": "true" }]));
    let risky = || rules(json!([{ "id": "risky", "when": "last.risk_level >= 3" }]));
    assert!(engine.reload(risky()).is_err());
    let report = engine.reload_with(schema_v2(), risky()).unwrap();
    assert_eq!(report.version, 2);

    let event = message_from(&pool_v2(), "acme.AuditEvent", r#"{"riskLevel": 3}"#);
    assert_eq!(hit_ids(&engine.eval(&[&event], &options()).unwrap()), ["risky"]);
    // 舊 schema 解碼的 message 沒有這個欄位，讀成預設值
    assert!(engine.eval(&[audit("{}")], &options()).unwrap().hits.is_empty());
    // 新 schema 不再登記 Order
    assert_eq!(
        engine.eval(&[order("{}")], &options()).unwrap_err(),
        EvalError::UnknownMessageType("acme.Order".into())
    );
    // 之後的 reload 沿用新 schema
    assert_eq!(engine.reload(risky()).unwrap().version, 3);
    assert_eq!(hit_ids(&engine.eval(&[&event], &options()).unwrap()), ["risky"]);
}

#[test]
fn messages_decoded_with_the_old_schema() {
    let engine = engine(json!([]));
    let snapshot = engine.snapshot();
    let new_rules = json!([
        { "id": "uses-score", "when": "last.score == \"high\"" },
        { "id": "other", "when": "last.user_id == \"u\"" },
    ]);
    engine.reload_with(schema_v2(), rules(new_rules)).unwrap();

    // `score` 從 int32 改成 string
    let old = audit(r#"{"userId": "u", "score": 7}"#);
    let result = engine.eval(&[&old], &options()).unwrap();
    assert_eq!(hit_ids(&result), ["other"]);
    let [error] = &result.errors[..] else { panic!("{:?}", result.errors) };
    assert_eq!(&*error.rule_id, "uses-score");
    assert_eq!(error.kind, RuleErrorKind::Record("score: expected string, found int".into()));

    let new = message_from(&pool_v2(), "acme.AuditEvent", r#"{"userId": "u", "score": "high"}"#);
    let result = engine.eval(&[&new], &options()).unwrap();
    assert_eq!((hit_ids(&result), result.errors.len()), (vec!["uses-score", "other"], 0));

    // 用舊快照解碼並求值，就完全不受影響
    let decoded = snapshot.decode("acme.AuditEvent", &old.encode_to_vec()).unwrap();
    assert!(snapshot.eval(&[decoded], &options()).unwrap().errors.is_empty());
}

/// 編譯時會停下來等待放行，參數是 `"panic"` 時則會 panic。
struct Gate {
    entered: Mutex<Sender<()>>,
    release: Mutex<Receiver<()>>,
}

const TIMEOUT: Duration = Duration::from_secs(30);

impl Function for Gate {
    fn signature(&self) -> Signature {
        Signature::new("gate").overload([Type::String], Type::Bool)
    }

    fn call<'a>(&self, _: &CallCx<'_>, _: &[Value<'a>]) -> Result<Value<'a>, FunctionError> {
        Ok(Value::Bool(true))
    }

    fn specialize(
        &self,
        consts: &[Option<Value<'static>>],
    ) -> Result<Option<Arc<dyn Function>>, FunctionError> {
        match &consts[0] {
            Some(Value::Str(text)) if text == "panic" => panic!("broken extension"),
            Some(Value::Str(text)) if text == "wait" => {
                self.entered.lock().unwrap().send(()).unwrap();
                self.release.lock().unwrap().recv_timeout(TIMEOUT).unwrap();
            }
            _ => {}
        }
        Ok(None)
    }
}

#[test]
fn evaluation_continues_during_reload() {
    let ((entered, wait_entered), (release, wait_release)) = (channel(), channel());
    let gate = Gate { entered: Mutex::new(entered), release: Mutex::new(wait_release) };
    let env = Env::builder().schema(schema()).function(gate).build().unwrap();
    let one = |id: &str, arg: &str| {
        let when = format!("gate(\"{arg}\")");
        rules(json!([{ "id": id, "message": "acme.Ping", "when": when }]))
    };
    let engine = Engine::new(env, one("old", "")).unwrap();
    let current = || {
        let result = engine.eval(&[ping("{}")], &options()).unwrap();
        (result.version, result.hits[0].rule_id.to_string())
    };

    thread::scope(|scope| {
        let reload = scope.spawn(|| engine.reload(one("new", "wait")).unwrap().version);
        wait_entered.recv_timeout(TIMEOUT).unwrap();
        // 新規則正在編譯
        assert_eq!(current(), (1, "old".into()));
        release.send(()).unwrap();
        assert_eq!(reload.join().unwrap(), 2);
    });
    assert_eq!(current(), (2, "new".into()));

    // 自訂函數 panic 之後仍可以 reload，函數在換 schema 後也還在
    let panicked = thread::scope(|scope| scope.spawn(|| engine.reload(one("x", "panic"))).join());
    assert!(panicked.is_err());
    assert_eq!(current(), (2, "new".into()));
    assert_eq!(engine.reload_with(schema(), one("last", "")).unwrap().version, 3);
    assert_eq!(current(), (3, "last".into()));
}

/// 每次求值看到的一定是完整的一份規則，而且與回報的版本相符。
#[test]
fn concurrent_evaluation_and_reload() {
    // 奇數版本每條規則都輸出 "odd"，偶數版本都輸出 "even"
    let set = |name: &str| {
        let rule = |id: usize| {
            let value = format!("\"{name}\"");
            json!({ "id": format!("{name}-{id}"), "when": "true", "emit": { "set": value } })
        };
        rules((0..20).map(rule).collect())
    };
    let env = Env::builder().schema(schema()).build().unwrap();
    let engine = Engine::new(env, set("odd")).unwrap();
    let batch = [ping("{}"), ping("{}")];
    let stop = AtomicBool::new(false);
    let seen: [[AtomicBool; 2]; 4] = Default::default();

    thread::scope(|scope| {
        let mut readers = Vec::new();
        for seen in &seen {
            readers.push(scope.spawn(|| {
                let mut newest = 0;
                while !stop.load(Ordering::Relaxed) {
                    let result = engine.eval(&batch, &options()).unwrap();
                    let expected = if result.version % 2 == 1 { "odd" } else { "even" };
                    assert_eq!(result.hits.len(), 20);
                    for hit in &result.hits {
                        assert!(hit.rule_id.starts_with(expected), "{}", result.version);
                        assert_eq!(serde_json::to_value(&hit.emit["set"]).unwrap(), expected);
                    }
                    assert!(result.version >= newest);
                    newest = result.version;
                    seen[usize::from(expected == "odd")].store(true, Ordering::Relaxed);
                }
            }));
        }
        // 每個執行緒都看過兩種規則才結束，確定真的有交錯
        let started = Instant::now();
        let mut version = 1;
        let all_seen = || seen.iter().flatten().all(|seen| seen.load(Ordering::Relaxed));
        while (version < 200 || !all_seen()) && started.elapsed() < TIMEOUT {
            if readers.iter().any(|reader| reader.is_finished()) {
                break; // 有檢查失敗，結束後 scope 會回報
            }
            version += 1;
            let name = if version % 2 == 1 { "odd" } else { "even" };
            let report = engine.reload(set(name));
            assert_eq!(report.map(|report| report.version).ok(), Some(version));
        }
        stop.store(true, Ordering::Relaxed);
        assert!(all_seen());
    });
}

#[test]
fn concurrent_reloads_are_serialized() {
    let engine = engine(json!([]));
    let versions = Mutex::new(Vec::new());
    thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                for _ in 0..25 {
                    let report =
                        engine.reload(rules(json!([{ "id": "r", "when": "true" }]))).unwrap();
                    versions.lock().unwrap().push(report.version);
                }
            });
        }
    });
    let mut versions = versions.into_inner().unwrap();
    versions.sort_unstable();
    assert_eq!(versions, (2..=101).collect::<Vec<_>>());
    assert_eq!(engine.snapshot().version(), 101);
}
