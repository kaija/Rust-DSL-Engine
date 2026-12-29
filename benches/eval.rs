//! 300 條規則對不同大小 batch 的解碼、求值與編譯時間，以及多執行緒共用引擎的時間。
//!
//! 執行 `cargo bench`；結果與解讀見 `docs/BENCHMARK.md`。
#![allow(missing_docs, clippy::unwrap_used, clippy::panic)]

use std::{
    hint::black_box,
    sync::Barrier,
    thread,
    time::{Duration, Instant},
};

use criterion::{BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};
use prost_reflect::{DescriptorPool, DynamicMessage, prost::Message};
use protorule::{Engine, Env, EvalOptions, Rule, Schema};
use serde_json::{Value as Json, json};

const EVENT: &str = "acme.AuditEvent";
const SIZES: [usize; 4] = [1, 10, 100, 1000];
const THREADS: [usize; 4] = [1, 2, 4, 8];
const COUNTRIES: [&str; 5] = ["TW", "JP", "US", "DE", "BR"];
const KINDS: [&str; 3] = ["LOGIN_OK", "LOGIN_FAIL", "EXPORT"];

fn pool() -> DescriptorPool {
    let fixtures = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");
    let files = protox::compile(["acme.proto"], [fixtures]).unwrap();
    DescriptorPool::from_file_descriptor_set(files).unwrap()
}

/// 只看最後一筆。
fn last_rule(i: usize) -> Json {
    let when = match i % 5 {
        0 => format!("last.type == \"EXPORT\" && last.bytes_out > {}", i * 1000),
        1 => format!("last.geo.country in [\"TW\", \"JP\"] && last.score > {}", i % 90),
        2 => format!("has(last.params[\"os\"]) && last.params[\"os\"] == \"os-{}\"", i % 7),
        3 => format!("last.user_id.starts_with(\"user-{}\") && hour(last.ts) < 6", i % 40),
        _ => format!("last.elapsed > {}s || last.note.contains(\"error {i}\")", 30 + i),
    };
    json!({ "when": when, "emit": { "score": "last.score" } })
}

/// 對之前的 record 做聚合。每三條有兩條先檢查 `last`，大多不必走訪。
fn prev_rule(i: usize) -> Json {
    match i % 3 {
        0 => json!({
            "let": { "failed": "prev.filter(p, p.type == \"LOGIN_FAIL\" && p.ts >= now() - 1h)" },
            "when": format!("last.type == \"EXPORT\" && failed.count() > {}", i % 20),
            "emit": { "fails": "failed.count()" },
        }),
        1 => json!({
            "when": format!(
                "last.type == \"LOGIN_OK\" && prev.unique(p, p.geo.country).count() > {}", i % 6
            ),
            "emit": { "countries": "records.unique(r, r.geo.country)" },
        }),
        _ => json!({
            "when": format!("last.bytes_out > prev.avg(p, p.bytes_out) * {}", 2 + i % 5),
            "emit": { "average": "prev.avg(p, p.bytes_out)" },
        }),
    }
}

/// 分組後以 regex 比對組內每一筆。
fn group_rule(i: usize) -> Json {
    json!({
        "group_by": ["msg.company_id", "msg.user_id"],
        "when": format!("records.count(r, r.note.matches(r\"error {}\\d*:\")) > 2", i % 10),
    })
}

/// 只分組，用來估計分組本身的時間。
fn group_only_rule(i: usize) -> Json {
    json!({
        "group_by": ["msg.company_id", "msg.user_id"],
        "when": format!("prev.count() > {}", 1000 + i),
    })
}

fn rules(count: usize, prefix: &str, rule: fn(usize) -> Json) -> Vec<Rule> {
    let rule = |i| {
        let mut json = rule(i);
        json["id"] = format!("{prefix}-{i}").into();
        json["message"] = EVENT.into();
        serde_json::from_value(json).unwrap()
    };
    (0..count).map(rule).collect()
}

/// 六成只看 `last`、三成聚合、一成分組加 regex。
fn mixed() -> Vec<Rule> {
    [rules(180, "last", last_rule), rules(90, "prev", prev_rule), rules(30, "group", group_rule)]
        .concat()
}

fn engine(rules: Vec<Rule>) -> Engine {
    let schema = Schema::from_descriptor_pool(pool(), &[EVENT]).unwrap();
    let env = Env::builder().schema(schema).build().unwrap();
    Engine::new(env, rules).unwrap_or_else(|errors| panic!("{errors}"))
}

/// 內容固定的事件：20 個使用者、5 個國家，最近一小時內平均分布。
///
/// 各種大小的最後一筆都相同，會走到的規則才會一樣，不同大小之間才能比較。
fn encoded(count: usize) -> Vec<Vec<u8>> {
    let descriptor = pool().get_message_by_name(EVENT).unwrap();
    let mut state = 7_u64;
    let mut random = |limit: u64| {
        // 線性同餘，只要求每次執行都相同
        state =
            state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (state >> 33) % limit
    };
    let mut event = |i: usize| {
        let is_last = i + 1 == count;
        let user = if is_last { 7 } else { random(20) };
        let kind = if is_last { "EXPORT" } else { KINDS[random(3) as usize] };
        let minute = i * 60 / count;
        let [country, os, score, bytes_out, elapsed, code] = if is_last {
            [0, 3, 50, 100_000, 45, 7]
        } else {
            [5, 9, 100, 500_000, 60, 200].map(&mut random)
        };
        let country = COUNTRIES[country as usize];
        let json = json!({
            "companyId": format!("company-{}", user % 4),
            "userId": format!("user-{user}"),
            "type": kind,
            "ts": format!("2026-03-01T11:{minute:02}:00Z"),
            "geo": { "country": country, "city": "city" },
            "params": { "os": format!("os-{os}"), "utm_source": "newsletter" },
            "score": score,
            "bytesOut": bytes_out.to_string(),
            "elapsed": format!("{elapsed}s"),
            "note": format!("error {code}: connection reset by peer"),
        });
        DynamicMessage::deserialize(descriptor.clone(), json).unwrap().encode_to_vec()
    };
    (0..count).map(&mut event).collect()
}

fn decode(engine: &Engine, batch: &[Vec<u8>]) -> Vec<DynamicMessage> {
    let rules = engine.snapshot();
    batch.iter().map(|bytes| rules.decode(EVENT, bytes).unwrap()).collect()
}

/// `threads` 個執行緒同時執行 `count` 次所需的時間。`prepare` 在各執行緒開始計時之前執行。
fn on_threads<T, R>(
    threads: usize,
    count: u64,
    prepare: impl Fn() -> T + Sync,
    run: impl Fn(&T) -> R + Sync,
) -> Duration {
    let ready = Barrier::new(threads + 1);
    thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                let input = prepare();
                ready.wait();
                for _ in 0..count {
                    black_box(run(black_box(&input)));
                }
                ready.wait();
            });
        }
        ready.wait();
        let started = Instant::now();
        ready.wait();
        started.elapsed()
    })
}

fn benchmarks(c: &mut Criterion) {
    let options = EvalOptions::new().now("2026-03-01T12:00:00Z".parse().unwrap());
    let all = engine(mixed());
    let result = all.eval(&decode(&all, &encoded(100)), &options).unwrap();
    assert!(!result.hits.is_empty() && result.errors.is_empty(), "{:?}", result.errors);

    let mut group = c.benchmark_group("decode");
    for size in SIZES {
        let bytes = encoded(size);
        group.throughput(Throughput::Elements(size as u64));
        group.bench_function(BenchmarkId::from_parameter(size), |b| {
            b.iter(|| decode(&all, black_box(&bytes)));
        });
    }
    group.finish();

    // 所有執行緒共用一個引擎。每秒筆數應該隨執行緒增加，沒有增加就是在互相等待
    let bytes = encoded(100);
    for name in ["decode_shared_100", "eval_shared_100"] {
        let mut group = c.benchmark_group(name);
        for threads in THREADS {
            group.throughput(Throughput::Elements(100 * threads as u64));
            group.bench_function(BenchmarkId::from_parameter(threads), |b| {
                b.iter_custom(|count| {
                    let prepare = || decode(&all, &bytes);
                    if name.starts_with("decode") {
                        on_threads(threads, count, prepare, |_| decode(&all, &bytes))
                    } else {
                        on_threads(threads, count, prepare, |batch| all.eval(batch, &options))
                    }
                });
            });
        }
        group.finish();
    }

    // 前一組是整份規則，其餘是其中一部分，用來看時間花在哪裡
    for (name, engine) in [
        ("eval", all),
        ("eval_last_180", engine(rules(180, "last", last_rule))),
        ("eval_prev_90", engine(rules(90, "prev", prev_rule))),
        ("eval_group_30", engine(rules(30, "group", group_rule))),
        ("eval_group_only_30", engine(rules(30, "group", group_only_rule))),
    ] {
        let mut group = c.benchmark_group(name);
        for size in SIZES {
            let batch = decode(&engine, &encoded(size));
            group.throughput(Throughput::Elements(size as u64));
            group.bench_function(BenchmarkId::from_parameter(size), |b| {
                b.iter(|| engine.eval(black_box(&batch), &options).unwrap());
            });
        }
        group.finish();
    }

    let schema = Schema::from_descriptor_pool(pool(), &[EVENT]).unwrap();
    let env = Env::builder().schema(schema).build().unwrap();
    c.bench_function("compile/300", |b| {
        b.iter_batched(
            mixed,
            |rules| env.compile(rules).unwrap(),
            criterion::BatchSize::SmallInput,
        );
    });
}

criterion_group! {
    name = benches;
    config = Criterion::default()
        .sample_size(20)
        .warm_up_time(Duration::from_millis(500))
        .measurement_time(Duration::from_millis(1500));
    targets = benchmarks
}
criterion_main!(benches);
