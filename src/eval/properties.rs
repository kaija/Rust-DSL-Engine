//! 屬性測試：依型別產生合法的規則，對任意資料求值。
#![allow(clippy::unwrap_used, clippy::panic)]

use std::{
    collections::{BTreeMap, HashMap},
    sync::OnceLock,
};

use jiff::SignedDuration;
use proptest::{option::of as maybe, prelude::*};
use prost_reflect::{DescriptorPool, DynamicMessage, MapKey, Value as Proto};

use super::{explain::Outcome, rule::eval_rule, *};
use crate::{
    check::rule::compile_rules,
    env::Env,
    eval::explain::explain_rule,
    functions::registry::Registry,
    record::testing::{TestRecord, TestValue, test_schema},
    rule::{OneOrMany, Rule},
    schema::{Schema, Type},
};

/// 由一串位元組決定的選擇。用完之後一律選第一個、也就是最簡單的，失敗時才容易縮小。
struct Generator<'g> {
    choices: std::vec::IntoIter<u8>,
    functions: &'g Registry,
    /// 看得到的 lambda 參數與 `let`
    names: Vec<(String, Shape)>,
    fresh: usize,
}

#[derive(Clone, PartialEq)]
enum Shape {
    Event,
    Item,
    Events,
    Scalar(Type),
    List(Type),
}

const SCALARS: [Type; 7] =
    [Type::Bool, Type::Int, Type::UInt, Type::Float, Type::String, Type::Timestamp, Type::Duration];

const ZONES: [&str; 3] = ["'Asia/Taipei'", "'America/New_York'", "last.company_id"];
const UNITS: [&str; 7] = ["'day'", "'second'", "'minute'", "'hour'", "'week'", "'month'", "'year'"];

impl<'g> Generator<'g> {
    fn new(choices: Vec<u8>, functions: &'g Registry) -> Self {
        Self { choices: choices.into_iter(), functions, names: Vec::new(), fresh: 0 }
    }

    fn pick(&mut self, count: usize) -> usize {
        self.choices.next().map_or(0, usize::from) % count
    }

    fn one<T: ToString>(&mut self, options: &[T]) -> String {
        options[self.pick(options.len())].to_string()
    }

    fn scalar_type(&mut self) -> Type {
        SCALARS[self.pick(SCALARS.len())].clone()
    }

    fn named(&self, shape: &Shape) -> Vec<String> {
        self.names.iter().filter(|(_, s)| s == shape).map(|(name, _)| name.clone()).collect()
    }

    /// `v0, 主體`
    fn lambda(&mut self, shape: Shape, body: impl FnOnce(&mut Self) -> String) -> String {
        let name = format!("v{}", self.fresh);
        self.fresh += 1;
        self.names.push((name.clone(), shape));
        let body = body(self);
        self.names.pop();
        format!("{name}, {body}")
    }

    /// 索引與個數：負的常數是編譯錯誤，負數只能來自資料。
    fn count(&mut self) -> String {
        let event = self.event(0);
        self.one(&["1".into(), "0".into(), "3".into(), format!("{event}.score")])
    }

    /// 時段長度：與 `count` 相同，負數只能來自資料。
    fn width(&mut self) -> String {
        let event = self.event(0);
        self.one(&["1h".into(), "0s".into(), "30d".into(), format!("{event}.elapsed")])
    }

    fn event(&mut self, depth: usize) -> String {
        let mut options = vec!["last".to_owned()];
        options.extend(self.named(&Shape::Event));
        if depth > 0 {
            let (events, count) = (self.events(depth - 1), self.count());
            options.extend([
                format!("{events}.first()"),
                format!("{events}.last()"),
                format!("{events}[{count}]"),
            ]);
        }
        self.one(&options)
    }

    fn events(&mut self, depth: usize) -> String {
        if depth == 0 {
            let mut options = vec!["records".to_owned(), "prev".to_owned()];
            options.extend(self.named(&Shape::Events));
            return self.one(&options);
        }
        let next = depth - 1;
        match self.pick(6) {
            0 => self.events(0),
            1 => {
                let list = self.events(next);
                let body = self.lambda(Shape::Event, |g| g.scalar(&Type::Bool, next));
                format!("{list}.filter({body})")
            }
            2 => format!("{}.tail({})", self.events(next), self.count()),
            3 => format!("[last, {}]", self.event(next)),
            4 => {
                let list = self.events(next);
                let body = self.lambda(Shape::Event, |g| g.scalar(&Type::Timestamp, next));
                format!("{list}.busiest({body}, {})", self.width())
            }
            _ => {
                let condition = self.scalar(&Type::Bool, next);
                format!("({condition} ? {} : {})", self.events(next), self.events(next))
            }
        }
    }

    fn items(&mut self, depth: usize) -> String {
        let items = format!("{}.items", self.event(0));
        if depth == 0 {
            return items;
        }
        match self.pick(3) {
            0 => items,
            1 => {
                let body = self.lambda(Shape::Item, |g| g.scalar(&Type::Bool, depth - 1));
                format!("{items}.filter({body})")
            }
            _ => format!("{items}.tail({})", self.count()),
        }
    }

    /// 不含運算的值。
    fn atom(&mut self, ty: &Type) -> String {
        let event = self.event(0);
        let (literals, fields, item): (&[&str], &[&str], &str) = match ty {
            Type::Bool => (&["true", "false"], &[], ""),
            Type::Int => (
                &["1", "0", "-1", "3", "9223372036854775807", "-9223372036854775808"],
                &["score", "points"],
                "qty",
            ),
            Type::UInt => (&["18446744073709551615"], &["bytes_out", "bytes_out"], ""),
            Type::Float => (&["0.5", "0.0", "-2.5", "1e308"], &["amount", "amount"], "price"),
            Type::String => (
                &["'a'", "''", "'中文 a'", "'12'", "'true'"],
                &["user_id", "note", "country", "geo.city", "params['a']", "codes[1]", "card"],
                "sku",
            ),
            Type::Timestamp => {
                (&["now()", "timestamp('2024-02-29T23:59:59.5Z')"], &["ts", "ts"], "")
            }
            Type::Duration => (&["1h30m", "500ms", "0s", "-30d"], &["elapsed", "elapsed"], ""),
            other => panic!("no atoms for {other}"),
        };
        let mut options: Vec<_> = literals.iter().map(ToString::to_string).collect();
        options.extend(fields.iter().map(|field| format!("{event}.{field}")));
        if !item.is_empty() {
            options.push(format!("{event}.items[0].{item}"));
            options.extend(self.named(&Shape::Item).iter().map(|name| format!("{name}.{item}")));
        }
        options.extend(self.named(&Shape::Scalar(ty.clone())));
        self.one(&options)
    }

    fn scalar(&mut self, ty: &Type, depth: usize) -> String {
        if depth == 0 {
            return self.atom(ty);
        }
        let next = depth - 1;
        match self.pick(8) {
            0 => self.atom(ty),
            1 => {
                let condition = self.scalar(&Type::Bool, next);
                format!("({condition} ? {} : {})", self.scalar(ty, next), self.scalar(ty, next))
            }
            2 => self.element(ty, next),
            3 | 4 => self.call(ty, next).unwrap_or_else(|| self.atom(ty)),
            _ => self.operation(ty, next),
        }
    }

    /// 由集合得到一個值。
    fn element(&mut self, ty: &Type, depth: usize) -> String {
        let list = self.list(ty, depth);
        let mut options = vec![
            format!("{list}.first()"),
            format!("{list}.last()"),
            format!("{list}[{}]", self.count()),
        ];
        if *ty != Type::Bool {
            options.extend([format!("{list}.min()"), format!("{list}.max()")]);
            let events = self.events(depth);
            let body = self.lambda(Shape::Event, |g| g.scalar(ty, depth));
            options.push(format!("{events}.max({body})"));
        }
        if matches!(ty, Type::Int | Type::UInt | Type::Float | Type::Duration) {
            options.push(format!("{list}.sum()"));
        }
        if matches!(ty, Type::Float | Type::Duration) {
            options.push(format!("{list}.avg()"));
        }
        self.one(&options)
    }

    fn operation(&mut self, ty: &Type, depth: usize) -> String {
        let two = |g: &mut Self, ty: &Type, op: &str| {
            format!("({} {op} {})", g.scalar(ty, depth), g.scalar(ty, depth))
        };
        match ty {
            Type::Bool => self.condition(depth),
            Type::Int => match self.pick(7) {
                0 => two(self, ty, "+"),
                1 => two(self, ty, "-"),
                2 => two(self, ty, "*"),
                3 => two(self, ty, "%"),
                4 => two(self, &Type::UInt, "-"),
                5 => format!("-({})", self.scalar(ty, depth)),
                _ => self.measure(depth),
            },
            Type::UInt => {
                let op = self.one(&["+", "*", "%"]);
                two(self, ty, &op)
            }
            Type::Float => match self.pick(4) {
                0 => {
                    let op = self.one(&["+", "-", "*"]);
                    two(self, ty, &op)
                }
                1 => {
                    let ty = [Type::Int, Type::UInt, Type::Float][self.pick(3)].clone();
                    two(self, &ty, "/")
                }
                // 不同數值型別混合時轉成 float
                2 => format!("({} * {})", self.scalar(&Type::Int, depth), self.atom(&Type::UInt)),
                _ => {
                    let from = [Type::Int, Type::UInt, Type::String][self.pick(3)].clone();
                    format!("float({})", self.scalar(&from, depth))
                }
            },
            Type::String => match self.pick(3) {
                0 => two(self, ty, "+"),
                1 => format!("string({}.type)", self.event(depth)),
                _ => {
                    let from = self.scalar_type();
                    format!("string({})", self.scalar(&from, depth))
                }
            },
            Type::Timestamp => {
                let op = self.one(&["+", "-"]);
                format!("({} {op} {})", self.scalar(ty, depth), self.scalar(&Type::Duration, depth))
            }
            Type::Duration => match self.pick(4) {
                0 => two(self, &Type::Timestamp, "-"),
                1 => two(self, ty, "+"),
                2 => two(self, ty, "-"),
                _ => format!("-({})", self.scalar(ty, depth)),
            },
            other => panic!("no operations for {other}"),
        }
    }

    /// 個數、長度與轉成 int。
    fn measure(&mut self, depth: usize) -> String {
        match self.pick(6) {
            0 => format!("{}.count()", self.events(depth)),
            1 => {
                let events = self.events(depth);
                let body = self.lambda(Shape::Event, |g| g.scalar(&Type::Bool, depth));
                format!("{events}.count({body})")
            }
            2 => format!("length({})", self.scalar(&Type::String, depth)),
            3 => {
                let event = self.event(depth);
                let field = self.one(&["params", "codes", "items"]);
                format!("length({event}.{field})")
            }
            4 => format!("int({}.type)", self.event(depth)),
            _ => {
                let from =
                    [Type::Float, Type::UInt, Type::String, Type::Bool][self.pick(4)].clone();
                format!("int({})", self.scalar(&from, depth))
            }
        }
    }

    fn condition(&mut self, depth: usize) -> String {
        let ordered = SCALARS[1 + self.pick(SCALARS.len() - 1)].clone();
        match self.pick(12) {
            0 | 1 => {
                let op = self.one(&["<", "<=", ">", ">=", "==", "!="]);
                format!("{} {op} {}", self.scalar(&ordered, depth), self.scalar(&ordered, depth))
            }
            2 => {
                let op = self.one(&["&&", "||"]);
                let mut item = || self.scalar(&Type::Bool, depth);
                format!("({} {op} {} {op} {})", item(), item(), item())
            }
            3 => format!("!({})", self.scalar(&Type::Bool, depth)),
            4 => format!("{} in {}", self.scalar(&ordered, depth), self.list(&ordered, depth)),
            5 => {
                let method = self.one(&["any", "all"]);
                let events = self.events(depth);
                let body = self.lambda(Shape::Event, |g| g.scalar(&Type::Bool, depth));
                format!("{events}.{method}({body})")
            }
            6 => {
                let event = self.event(depth);
                let index = self.count();
                let place = self.one(&[
                    "score".to_owned(),
                    "geo".to_owned(),
                    "geo.city".to_owned(),
                    "bytes_out".to_owned(),
                    "amount".to_owned(),
                    "items".to_owned(),
                    "params['a']".to_owned(),
                    format!("codes[{index}]"),
                    format!("items[{index}].sku"),
                    "points".to_owned(),
                ]);
                format!("has({event}.{place})")
            }
            7 => {
                let kinds = self.one(&["'EXPORT'", "'LOGIN_OK'"]);
                format!("{}.type == {kinds}", self.event(depth))
            }
            8 => format!("{}.type != {}.type", self.event(depth), self.event(depth)),
            9 => format!("{}.type in ['LOGIN_FAIL', 'EXPORT']", self.event(depth)),
            10 => format!("{} in {}.params", self.scalar(&Type::String, depth), self.event(0)),
            // 數值混合比較
            _ => {
                format!("{} < {}", self.scalar(&Type::Int, depth), self.scalar(&Type::Float, depth))
            }
        }
    }

    fn list(&mut self, ty: &Type, depth: usize) -> String {
        if depth == 0 {
            let mut options = vec![format!("[{}, {}]", self.atom(ty), self.atom(ty))];
            options.extend(self.named(&Shape::List(ty.clone())));
            return self.one(&options);
        }
        let next = depth - 1;
        match self.pick(9) {
            0 => self.list(ty, 0),
            1 | 2 => {
                let method = self.one(&["map", "unique"]);
                let events = self.events(next);
                let body = self.lambda(Shape::Event, |g| g.scalar(ty, next));
                format!("{events}.{method}({body})")
            }
            3 => {
                let items = self.items(next);
                let body = self.lambda(Shape::Item, |g| g.scalar(ty, next));
                format!("{items}.map({body})")
            }
            4 => {
                let events = self.events(next);
                let body = self.lambda(Shape::Event, |g| g.scalar(ty, next));
                format!("{events}.top({body}, {})", self.count())
            }
            5 => format!("{}.unique()", self.list(ty, next)),
            6 => {
                let method = self.one(&["tail", "top"]);
                format!("{}.{method}({})", self.list(ty, next), self.count())
            }
            7 => {
                let list = self.list(ty, next);
                let shape = Shape::Scalar(ty.clone());
                let body = self.lambda(shape, |g| g.scalar(&Type::Bool, next));
                format!("{list}.filter({body})")
            }
            _ => self
                .call(&Type::list(ty.clone()), next)
                .unwrap_or_else(|| format!("[{}]", self.scalar(ty, next))),
        }
    }

    /// 任何一個結果是 `ty` 的內建函數。由簽名產生參數，新增的函數會自動納入。
    fn call(&mut self, ty: &Type, depth: usize) -> Option<String> {
        let registry = self.functions;
        let mut names: Vec<_> = registry.names().collect();
        names.sort_unstable();
        let overloads = names.iter().flat_map(|name| {
            registry.get(name).unwrap().overloads.iter().map(move |overload| (*name, overload))
        });
        let usable: Vec<_> = overloads.filter(|(_, overload)| overload.ret == *ty).collect();
        if usable.is_empty() {
            return None;
        }
        let (name, overload) = usable[self.pick(usable.len())];
        let extra = if overload.rest.is_some() { self.pick(3) } else { 0 };
        let count = overload.params.len() + extra;
        let args: Vec<_> = (0..count)
            .map(|index| self.argument(name, index, overload.param(index).unwrap(), depth))
            .collect();
        Some(match args.split_first() {
            Some((first, rest)) if self.pick(2) == 1 => {
                format!("({first}).{name}({})", rest.join(", "))
            }
            _ => format!("{name}({})", args.join(", ")),
        })
    }

    /// 有些參數一定要是合法的常數；可以來自資料的，就讓它有機會不合法。
    fn argument(&mut self, function: &str, index: usize, ty: &Type, depth: usize) -> String {
        let text = format!("{}.user_id", self.event(0));
        match (function, index) {
            ("matches", 1) => self.one(&["'a'", "r'^\\d+$'", "''", "'(?i)A|中'"]),
            ("format", 1) => self.one(&["'%F'", "'%Y-%m-%dT%H:%M:%S %z'", "'%A %j %U'"]),
            ("date_add" | "date_diff", 2) => self.one(&UNITS),
            ("date" | "year" | "month" | "day" | "hour" | "weekday", 1)
            | ("format", 2)
            | ("date_add" | "date_diff", 3) => self.one(&ZONES),
            ("split" | "replace", 1) => self.one(&["'a'".to_owned(), "'中'".to_owned(), text]),
            ("timestamp", 0) => self.one(&["'2026-03-08T07:00:00Z'".to_owned(), text]),
            ("round", 1) => self.one(&["2", "0", "15"]),
            ("bucket", 1) => "[0, 10.5]".into(),
            ("bucket", 2) => "['low', 'mid', 'high']".into(),
            _ => match ty {
                Type::List(elem) => self.list(elem, depth),
                ty => self.scalar(ty, depth),
            },
        }
    }

    fn rule(&mut self) -> Rule {
        let mut definitions = BTreeMap::new();
        for (name, shape) in [
            ("n", Shape::Scalar(Type::Int)),
            ("events", Shape::Events),
            ("text", Shape::Scalar(Type::String)),
            ("numbers", Shape::List(Type::Float)),
        ] {
            let source = match &shape {
                Shape::Scalar(ty) => self.scalar(ty, 2),
                Shape::List(ty) => self.list(ty, 2),
                _ => self.events(2),
            };
            definitions.insert(name.to_owned(), source);
            // 之後的定義可以引用前面的
            self.names.push((name.to_owned(), shape));
        }
        let keys = ["msg.user_id", "msg.type", "date(msg.ts)", "5 % msg.score", "msg.points"];
        let group_by = (0..self.pick(3)).map(|_| self.one(&keys)).collect();
        let when = if self.pick(2) == 0 { "true".into() } else { self.scalar(&Type::Bool, 3) };
        let (single, many) = (self.scalar_type(), self.scalar_type());
        let emit = BTreeMap::from([
            ("a".to_owned(), self.scalar(&single, 4)),
            ("b".to_owned(), self.list(&many, 3)),
            ("c".to_owned(), "[a, a]".to_owned()),
        ]);
        let evidence = if self.pick(2) == 0 { self.events(3) } else { self.event(3) };
        Rule {
            id: "r".into(),
            group_by: OneOrMany(group_by),
            definitions,
            when,
            emit,
            evidence: Some(evidence),
            ..Rule::default()
        }
    }
}

/// 一筆資料，可以轉成任一種後端。
#[derive(Clone, Debug)]
enum Data {
    Event {
        company: String,
        user: String,
        kind: i32,
        ts: Option<Timestamp>,
        geo: Option<(String, String)>,
        params: BTreeMap<String, String>,
        score: Option<i32>,
        bytes_out: u64,
        elapsed: Option<SignedDuration>,
        note: Option<String>,
        codes: BTreeMap<i32, String>,
    },
    Order {
        user: String,
        ts: Option<Timestamp>,
        amount: f64,
        items: Vec<(String, i32, f64)>,
        card: Option<String>,
        points: Option<i64>,
    },
}

impl Data {
    fn to_test_record(&self) -> TestRecord {
        /// 沒有值就不設定
        fn set<V: Into<TestValue>>(record: TestRecord, name: &str, value: Option<V>) -> TestRecord {
            match value {
                Some(value) => record.with(name, value),
                None => record,
            }
        }
        match self {
            Self::Event {
                company,
                user,
                kind,
                ts,
                geo,
                params,
                score,
                bytes_out,
                elapsed,
                note,
                codes,
            } => {
                let text = |(k, v): (&String, &String)| {
                    (TestValue::from(k.as_str()), TestValue::from(v.as_str()))
                };
                let code = |(k, v): (&i32, &String)| (*k, TestValue::from(v.as_str()));
                let record = TestRecord::new("acme.AuditEvent")
                    .with("company_id", company.as_str())
                    .with("user_id", user.as_str())
                    .with("type", TestValue::Enum(*kind))
                    .with("params", TestValue::map(params.iter().map(text)))
                    .with("bytes_out", *bytes_out)
                    .with("codes", TestValue::map(codes.iter().map(code)));
                let geo = geo.as_ref().map(|(country, city)| {
                    TestRecord::new("acme.Geo")
                        .with("country", country.as_str())
                        .with("city", city.as_str())
                });
                let record = set(set(record, "ts", *ts), "geo", geo);
                let record = set(set(record, "score", *score), "elapsed", *elapsed);
                set(record, "note", note.as_deref())
            }
            Self::Order { user, ts, amount, items, card, points } => {
                let item = |(sku, qty, price): &(String, i32, f64)| {
                    TestRecord::new("acme.Item")
                        .with("sku", sku.as_str())
                        .with("qty", *qty)
                        .with("price", *price)
                };
                let record = TestRecord::new("acme.Order")
                    .with("user_id", user.as_str())
                    .with("amount", *amount)
                    .with("items", items.iter().map(item).collect::<Vec<_>>());
                let record = set(set(record, "ts", *ts), "card", card.as_deref());
                set(record, "points", *points)
            }
        }
    }

    fn to_message(&self) -> DynamicMessage {
        fn message(name: &str, fields: Vec<(&str, Option<Proto>)>) -> DynamicMessage {
            let mut message = DynamicMessage::new(pool().get_message_by_name(name).unwrap());
            for (field, value) in fields {
                if let Some(value) = value {
                    message.set_field_by_name(field, value);
                }
            }
            message
        }
        fn time(name: &str, seconds: i64, nanos: i32) -> Proto {
            let fields =
                vec![("seconds", Some(Proto::I64(seconds))), ("nanos", Some(Proto::I32(nanos)))];
            Proto::Message(message(name, fields))
        }
        let text = |text: &String| Proto::String(text.clone());
        let moment = |ts: &Timestamp| {
            // protobuf 的 nanos 不會是負的
            let nanos = ts.subsec_nanosecond();
            let (seconds, nanos) = if nanos < 0 {
                (ts.as_second() - 1, nanos + 1_000_000_000)
            } else {
                (ts.as_second(), nanos)
            };
            time("google.protobuf.Timestamp", seconds, nanos)
        };
        match self {
            Self::Event {
                company,
                user,
                kind,
                ts,
                geo,
                params,
                score,
                bytes_out,
                elapsed,
                note,
                codes,
            } => {
                let geo = geo.as_ref().map(|(country, city)| {
                    let fields = vec![("country", Some(text(country))), ("city", Some(text(city)))];
                    Proto::Message(message("acme.Geo", fields))
                });
                let note = note.as_ref().map(|note| {
                    let fields = vec![("value", Some(text(note)))];
                    Proto::Message(message("google.protobuf.StringValue", fields))
                });
                let params: HashMap<_, _> =
                    params.iter().map(|(k, v)| (MapKey::String(k.clone()), text(v))).collect();
                let codes: HashMap<_, _> =
                    codes.iter().map(|(k, v)| (MapKey::I32(*k), text(v))).collect();
                let span = |d: &SignedDuration| {
                    time("google.protobuf.Duration", d.as_secs(), d.subsec_nanos())
                };
                message(
                    "acme.AuditEvent",
                    vec![
                        ("company_id", Some(text(company))),
                        ("user_id", Some(text(user))),
                        ("type", Some(Proto::EnumNumber(*kind))),
                        ("ts", ts.as_ref().map(moment)),
                        ("geo", geo),
                        ("params", Some(Proto::Map(params))),
                        ("score", score.map(Proto::I32)),
                        ("bytes_out", Some(Proto::U64(*bytes_out))),
                        ("elapsed", elapsed.as_ref().map(span)),
                        ("note", note),
                        ("codes", Some(Proto::Map(codes))),
                    ],
                )
            }
            Self::Order { user, ts, amount, items, card, points } => {
                let item = |(sku, qty, price): &(String, i32, f64)| {
                    let fields = vec![
                        ("sku", Some(text(sku))),
                        ("qty", Some(Proto::I32(*qty))),
                        ("price", Some(Proto::F64(*price))),
                    ];
                    Proto::Message(message("acme.Item", fields))
                };
                message(
                    "acme.Order",
                    vec![
                        ("user_id", Some(text(user))),
                        ("ts", ts.as_ref().map(moment)),
                        ("amount", Some(Proto::F64(*amount))),
                        ("items", Some(Proto::List(items.iter().map(item).collect()))),
                        ("card", card.as_ref().map(text)),
                        ("points", points.map(Proto::I64)),
                    ],
                )
            }
        }
    }
}

fn pool() -> &'static DescriptorPool {
    static POOL: OnceLock<DescriptorPool> = OnceLock::new();
    POOL.get_or_init(|| {
        let fixtures = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");
        let files = protox::compile(["acme.proto"], [fixtures]).unwrap();
        DescriptorPool::from_file_descriptor_set(files).unwrap()
    })
}

fn text() -> impl Strategy<Value = String> {
    let useful =
        vec!["", "a", "中文 a", "12", "-3", "1.5", "true", "Asia/Taipei", "2026-01-01T00:00:00Z"];
    prop_oneof![3 => prop::sample::select(useful).prop_map(Into::into), 1 => ".{0,6}"]
}

fn float() -> impl Strategy<Value = f64> {
    let special = vec![0.0, -0.0, 1.5, 100.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY, f64::MAX];
    prop_oneof![prop::sample::select(special), any::<f64>()]
}

fn moment() -> impl Strategy<Value = Timestamp> {
    let near = 1_772_366_400 - 90 * 86400..1_772_366_400 + 86400_i64;
    let all = Timestamp::MIN.as_second() + 1..Timestamp::MAX.as_second();
    (prop_oneof![4 => near, 1 => all], prop_oneof![Just(0), 0..1_000_000_000])
        .prop_map(|(seconds, nanos)| Timestamp::new(seconds, nanos).unwrap())
}

fn span() -> impl Strategy<Value = SignedDuration> {
    let seconds = prop_oneof![4 => -100_000..100_000_i64, 1 => any::<i64>()];
    (seconds, 0..1_000_000_000_i32).prop_map(|(seconds, nanos)| {
        SignedDuration::new(seconds, if seconds < 0 { -nanos } else { nanos })
    })
}

fn event() -> impl Strategy<Value = Data> {
    let score = || prop_oneof![4 => -3..5, 1 => any::<i32>()];
    let maps = (
        prop::collection::btree_map(text(), text(), 0..3),
        prop::collection::btree_map(score(), text(), 0..3),
    );
    let first = (text(), text(), 0..5, maybe(moment()), maybe((text(), text())));
    let second =
        (maybe(score()), prop_oneof![0..5_u64, any::<u64>()], maybe(span()), maybe(text()));
    (first, second, maps).prop_map(
        |((company, user, kind, ts, geo), (score, bytes_out, elapsed, note), (params, codes))| {
            Data::Event {
                company,
                user,
                kind,
                ts,
                geo,
                params,
                score,
                bytes_out,
                elapsed,
                note,
                codes,
            }
        },
    )
}

fn order() -> impl Strategy<Value = Data> {
    let item = (text(), prop_oneof![-3..5, any::<i32>()], float());
    let payment = prop_oneof![
        Just((None, None)),
        text().prop_map(|card| (Some(card), None)),
        prop_oneof![-3..5_i64, any::<i64>()].prop_map(|points| (None, Some(points))),
    ];
    (text(), maybe(moment()), float(), prop::collection::vec(item, 0..3), payment).prop_map(
        |(user, ts, amount, items, (card, points))| Data::Order {
            user,
            ts,
            amount,
            items,
            card,
            points,
        },
    )
}

/// 編譯一條規則並對 batch 求值；結果用 `Debug` 比較，JSON 分不出 NaN。
fn run<R: Record>(schema: Schema, rule: &Rule, batch: &[R], limits: &Limits) -> String {
    let env = Env::builder().schema(schema).limits(limits.clone()).build().unwrap();
    let rules = compile_rules(&env, std::slice::from_ref(rule))
        .unwrap_or_else(|errors| panic!("產生了不合法的規則\n{rule:#?}\n{errors}"));
    let batch: Vec<&dyn Record> = batch.iter().map(|record| record as &dyn Record).collect();
    let compiled = rules.iter().find(|rule| batch[0].is_type(&rule.message)).unwrap();
    let now = "2026-03-01T12:00:00Z".parse().unwrap();
    let input = Input { batch: &batch, now, tz: &TimeZone::UTC, limits };

    let result = eval_rule(compiled, input);
    let explained = match explain_rule(compiled, input, &env.schema).outcome {
        Outcome::Hit(hit) => Ok(Some(hit)),
        Outcome::Miss => Ok(None),
        Outcome::Error(error) => Err(Box::new(error)),
    };
    assert_eq!(format!("{result:?}"), format!("{explained:?}"), "{rule:#?}");
    format!("{result:?} {:?}", compiled.missing)
}

fn prost_schema() -> Schema {
    let roots = ["acme.AuditEvent", "acme.Order", "acme.Ping"];
    Schema::from_descriptor_pool(pool().clone(), &roots).unwrap()
}

fn registry() -> &'static Registry {
    static REGISTRY: OnceLock<Registry> = OnceLock::new();
    REGISTRY.get_or_init(|| Registry::with_builtins().unwrap())
}

proptest! {
    /// 合法的規則一定能編譯，對任何資料求值都不會 panic；兩種後端與 explain 的結果相同。
    #[test]
    fn backends_agree(
        choices in prop::collection::vec(any::<u8>(), 0..250),
        batch in prop_oneof![
            prop::collection::vec(event(), 1..7),
            prop::collection::vec(order(), 1..7),
        ],
    ) {
        let rule = Generator::new(choices, registry()).rule();
        let limits = Limits { max_steps: 20_000, max_string_len: 4096, ..Limits::default() };
        let records: Vec<_> = batch.iter().map(Data::to_test_record).collect();
        let messages: Vec<_> = batch.iter().map(Data::to_message).collect();
        let expected = run(test_schema().clone(), &rule, &records, &limits);
        let actual = run(prost_schema(), &rule, &messages, &limits);
        prop_assert_eq!(actual, expected, "{:#?}", rule);
    }

    /// `busiest`：與「從每一筆開始各數一次」的簡單寫法相同，不受原本順序影響。
    #[test]
    fn busiest(
        seconds in prop::collection::vec(0..40_i64, 1..25),
        width in 0..15_i64,
    ) {
        let batch: Vec<_> = seconds
            .iter()
            .map(|&second| Timestamp::from_second(second).unwrap())
            .map(|ts| TestRecord::new("acme.AuditEvent").with("ts", ts))
            .collect();
        let within = |start: i64| -> Vec<usize> {
            let inside = |index: &usize| (start..=start + width).contains(&seconds[*index]);
            (0..seconds.len()).filter(inside).collect()
        };
        // `max_by_key` 取最後一個，所以從晚到早找，一樣多時得到最早的
        let expected = (0..40).rev().map(within).max_by_key(Vec::len).unwrap();

        let rule = Rule {
            id: "r".into(),
            message: OneOrMany(vec!["acme.AuditEvent".into()]),
            when: "true".into(),
            evidence: Some(format!("records.busiest(r, r.ts, {width}s)")),
            ..Rule::default()
        };
        let env = Env::builder().schema(test_schema().clone()).build().unwrap();
        let rules = compile_rules(&env, &[rule]).unwrap_or_else(|errors| panic!("{errors}"));
        let batch: Vec<&dyn Record> = batch.iter().map(|record| record as &dyn Record).collect();
        let now = Timestamp::UNIX_EPOCH;
        let input = Input { batch: &batch, now, tz: &TimeZone::UTC, limits: &env.limits };
        prop_assert_eq!(eval_rule(&rules[0], input).unwrap().unwrap().evidence, expected);
    }

    /// 分組：與逐筆比較 key 的簡單寫法相同；`evidence` 遞增、不重複且都在組內。
    #[test]
    fn groups(
        choices in prop::collection::vec(any::<u8>(), 0..60),
        rows in prop::collection::vec((0..3_u8, 0..3, prop::option::of(0..2)), 1..12),
        keys in prop::sample::subsequence(vec!["msg.user_id", "msg.type", "msg.score"], 0..=3),
    ) {
        let record = |(index, (user, kind, score)): (usize, &(u8, i32, Option<i32>))| {
            let record = TestRecord::new("acme.AuditEvent")
                .with("user_id", ["", "a", "b"][usize::from(*user)])
                .with("type", TestValue::Enum(*kind))
                .with("bytes_out", index as u64);
            match score {
                Some(score) => record.with("score", *score),
                None => record,
            }
        };
        let batch: Vec<_> = rows.iter().enumerate().map(record).collect();
        // 沒設定的 score 與 0 是同一組
        let key = |(user, kind, score): &(u8, i32, Option<i32>)| {
            keys.iter().map(|key| match *key {
                "msg.user_id" => i32::from(*user),
                "msg.type" => *kind,
                _ => score.unwrap_or(0),
            }).collect::<Vec<_>>()
        };
        let last = rows.len() - 1;
        let group: Vec<_> =
            (0..rows.len()).filter(|&index| key(&rows[index]) == key(&rows[last])).collect();

        let mut generator = Generator::new(choices, registry());
        let evidence = generator.events(3);
        let rule = |evidence: Option<String>| Rule {
            id: "r".into(),
            group_by: OneOrMany(keys.iter().map(ToString::to_string).collect()),
            when: "records.count() == prev.count() + 1".into(),
            emit: BTreeMap::from([
                ("all".to_owned(), "records.map(r, int(r.bytes_out))".to_owned()),
                ("before".to_owned(), "prev.map(r, int(r.bytes_out))".to_owned()),
                ("end".to_owned(), "int(records.last().bytes_out)".to_owned()),
            ]),
            evidence,
            ..Rule::default()
        };
        let env = Env::builder().schema(test_schema().clone()).build().unwrap();
        let rules = compile_rules(&env, &[rule(None), Rule { id: "e".into(), ..rule(Some(evidence)) }]);
        let mut rules = rules.unwrap_or_else(|errors| panic!("{errors}"));
        rules.retain(|rule| &*rule.message == "acme.AuditEvent");
        let batch: Vec<&dyn Record> = batch.iter().map(|record| record as &dyn Record).collect();
        let now = Timestamp::UNIX_EPOCH;
        let input = Input { batch: &batch, now, tz: &TimeZone::UTC, limits: &env.limits };

        let hit = eval_rule(&rules[0], input).unwrap().unwrap();
        let emitted = serde_json::to_value(&hit.emit).unwrap();
        prop_assert_eq!(&emitted["all"], &serde_json::json!(group));
        prop_assert_eq!(&emitted["before"], &serde_json::json!(group[..group.len() - 1]));
        prop_assert_eq!(&emitted["end"], &serde_json::json!(last));
        prop_assert_eq!(hit.evidence, [last]);
        if let Ok(hit) = eval_rule(&rules[1], input) {
            let evidence = hit.unwrap().evidence;
            prop_assert!(evidence.is_sorted_by(|a, b| a < b), "{:?}", evidence);
            prop_assert!(evidence.iter().all(|index| group.contains(index)), "{:?}", evidence);
        }
    }
}
