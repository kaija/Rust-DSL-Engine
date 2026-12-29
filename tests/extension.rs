//! 設計文件 §14 的擴充範例，以及 `Env` 對擴充函數的檢查。
#![allow(clippy::unwrap_used)]

use std::{borrow::Cow, cell::Cell, rc::Rc};

use jiff::{Timestamp, tz::TimeZone};
use protorule::{
    Aggregate, CallCx, Engine, Env, EnvError, EvalOptions, FieldDef, Function, FunctionError,
    Record, RecordError, Schema, Signature, Type, Value,
};

struct Risk;

impl Function for Risk {
    fn signature(&self) -> Signature {
        Signature::new("risk").overload([Type::Float, Type::String], Type::Float)
    }

    fn call<'a>(&self, _cx: &CallCx<'_>, args: &[Value<'a>]) -> Result<Value<'a>, FunctionError> {
        let [Value::Float(amount), Value::Str(country)] = args else {
            unreachable!("checked by signature")
        };
        Ok(Value::Float(if country == "XX" { amount * 2.0 } else { *amount }))
    }
}

struct Percentile;

impl Aggregate for Percentile {
    type State = (f64, Vec<f64>);

    fn signature(&self) -> Signature {
        Signature::new("percentile").overload([Type::Float, Type::Float], Type::Float)
    }

    fn init(&self, _cx: &CallCx<'_>, extra: &[Value<'_>]) -> Result<Self::State, FunctionError> {
        let [Value::Float(rank)] = extra else { unreachable!("checked by signature") };
        if !(0.0..=100.0).contains(rank) {
            return Err(FunctionError::Failed("percentile must be between 0 and 100".into()));
        }
        Ok((*rank, Vec::new()))
    }

    fn step(&self, state: &mut Self::State, item: Value<'_>) -> Result<(), FunctionError> {
        let Value::Float(value) = item else { unreachable!("checked by signature") };
        state.1.push(value);
        Ok(())
    }

    fn finish(&self, (rank, mut values): Self::State) -> Result<Value<'static>, FunctionError> {
        values.sort_by(f64::total_cmp);
        let index = rank / 100.0 * values.len().saturating_sub(1) as f64;
        Ok(Value::Float(values.get(index.round() as usize).copied().unwrap_or(0.0)))
    }
}

/// 狀態不是 `Send`。
struct NotSend;

impl Aggregate for NotSend {
    type State = Rc<Cell<i64>>;

    fn signature(&self) -> Signature {
        Signature::new("not_send").overload([Type::Int], Type::Int)
    }

    fn init(&self, _: &CallCx<'_>, _: &[Value<'_>]) -> Result<Self::State, FunctionError> {
        Ok(Rc::default())
    }

    fn step(&self, state: &mut Self::State, _: Value<'_>) -> Result<(), FunctionError> {
        state.set(state.get() + 1);
        Ok(())
    }

    fn finish(&self, state: Self::State) -> Result<Value<'static>, FunctionError> {
        Ok(Value::Int(state.get()))
    }
}

/// 只有簽名的函數，用來測試登記時的檢查。
struct Declared(Signature);

impl Function for Declared {
    fn signature(&self) -> Signature {
        self.0.clone()
    }

    fn call<'a>(&self, _: &CallCx<'_>, _: &[Value<'a>]) -> Result<Value<'a>, FunctionError> {
        Err(FunctionError::Failed("not implemented".into()))
    }
}

impl Aggregate for Declared {
    type State = ();

    fn signature(&self) -> Signature {
        self.0.clone()
    }

    fn init(&self, _: &CallCx<'_>, _: &[Value<'_>]) -> Result<(), FunctionError> {
        Ok(())
    }

    fn step(&self, _: &mut (), _: Value<'_>) -> Result<(), FunctionError> {
        Ok(())
    }

    fn finish(&self, _: ()) -> Result<Value<'static>, FunctionError> {
        Ok(Value::Int(0))
    }
}

fn schema() -> Schema {
    let fields = vec![FieldDef::new("id", 1, Type::String)];
    Schema::builder().message("t.M", fields).root("t.M").build().unwrap()
}

#[test]
fn examples_register() {
    let builder = Env::builder().schema(schema());
    assert!(builder.function(Risk).aggregate(Percentile).aggregate(NotSend).build().is_ok());
}

/// 不經過 protobuf 的資料來源。
struct Payment {
    amount: f64,
    country: &'static str,
}

impl Record for Payment {
    fn type_name(&self) -> Cow<'_, str> {
        "shop.Payment".into()
    }

    fn get<'a>(&'a self, field: &'a FieldDef) -> Result<Option<Value<'a>>, RecordError> {
        Ok(match field.number {
            1 => Some(Value::Float(self.amount)),
            2 => Some(Value::Str(self.country.into())),
            _ => None,
        })
    }
}

#[test]
fn examples_run_in_engine() {
    let fields =
        vec![FieldDef::new("amount", 1, Type::Float), FieldDef::new("country", 2, Type::String)];
    let schema = Schema::builder().message("shop.Payment", fields).root("shop.Payment").build();
    let env = Env::builder()
        .schema(schema.unwrap())
        .function(Risk)
        .aggregate(Percentile)
        .aggregate(NotSend)
        .build()
        .unwrap();
    let rule = serde_json::json!([{
        "id": "risky",
        "when": "risk(last.amount, last.country) > 500",
        "emit": {
            "risk": "last.amount.risk(last.country)",
            "p50": "records.percentile(r, r.amount, 50)",
            "count": "records.map(r, 1).not_send()",
        },
    }, {
        "id": "bad-rank",
        "when": "records.percentile(r, r.amount, 101) > 0",
    }]);
    let engine = Engine::new(env, serde_json::from_value(rule).unwrap()).unwrap();
    let pay = |amount, country| Payment { amount, country };
    let batch = [pay(10.0, "TW"), pay(20.0, "TW"), pay(300.0, "XX")];
    let result = engine.eval(&batch, &EvalOptions::new()).unwrap();
    assert_eq!(
        serde_json::to_value(&result).unwrap(),
        serde_json::json!({
            "version": 1,
            "hits": [{
                "rule_id": "risky",
                "tags": [],
                "key": [],
                "emit": { "risk": 600.0, "p50": 20.0, "count": 3 },
                "evidence": [2],
            }],
            "errors": [{
                "rule_id": "bad-rank",
                "section": "when",
                "line": 1,
                "column": 1,
                "matched": false,
                "kind": { "function": "percentile must be between 0 and 100" },
            }],
        })
    );
}

#[test]
fn examples_run() {
    let tz = TimeZone::UTC;
    let cx = CallCx::new(Timestamp::UNIX_EPOCH, &tz);
    let risk = Risk.call(&cx, &[Value::Float(10.0), Value::Str("XX".into())]).unwrap();
    assert!(matches!(risk, Value::Float(20.0)));

    let mut state = Percentile.init(&cx, &[Value::Float(95.0)]).unwrap();
    for value in 1..=101 {
        Percentile.step(&mut state, Value::Float(f64::from(value))).unwrap();
    }
    assert!(matches!(Percentile.finish(state).unwrap(), Value::Float(96.0)));
}

#[test]
fn registration_errors() {
    let function = |signature: Signature| {
        let built = Env::builder().schema(schema()).function(Declared(signature)).build();
        built.err().unwrap()
    };
    let aggregate = |signature: Signature| {
        let built = Env::builder().schema(schema()).aggregate(Declared(signature)).build();
        built.err().unwrap()
    };
    let nullary = |name: &str| Signature::new(name).overload([], Type::Int);

    assert_eq!(Env::builder().build().err().unwrap(), EnvError::MissingSchema);
    for name in ["", "9a", "a-b", "last", "null"] {
        assert_eq!(function(nullary(name)), EnvError::InvalidName(name.into()));
    }
    for name in ["now", "count", "has"] {
        assert_eq!(function(nullary(name)), EnvError::DuplicateFunction(name.into()));
    }
    assert_eq!(function(Signature::new("f")), EnvError::NoOverloads("f".into()));
    let ty = Type::list(Type::message("t.M"));
    assert_eq!(
        function(Signature::new("f").overload([ty.clone()], Type::Int)),
        EnvError::UnsupportedType { function: "f".into(), ty }
    );
    assert_eq!(aggregate(nullary("f")), EnvError::MissingElement("f".into()));
    let ambiguous = Signature::new("f")
        .overload([Type::Int], Type::Int)
        .overload([Type::Int, Type::Int, Type::Int], Type::Int);
    assert_eq!(aggregate(ambiguous), EnvError::AmbiguousArity("f".into()));

    let twice = Env::builder().schema(schema()).function(Risk).function(Risk).build();
    assert_eq!(twice.err().unwrap(), EnvError::DuplicateFunction("risk".into()));
}
