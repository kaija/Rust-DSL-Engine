//! 用 Rust 擴充規則可以使用的函數。
//!
//! 執行：`cargo run --example custom_function`

use std::{error::Error, net::Ipv4Addr, sync::Arc};

use prost_reflect::{DescriptorPool, DynamicMessage};
use protorule::{
    Aggregate, CallCx, Engine, Env, EvalOptions, Function, FunctionError, Rule, Schema, Signature,
    Type, Value,
};

/// `ip_in(ip, "10.0.0.0/8")`：IPv4 位址是否在網段內。
struct IpIn;

/// 網段已經解析好的 `ip_in`。
struct IpInNetwork(Network);

#[derive(Clone, Copy)]
struct Network {
    address: u32,
    mask: u32,
}

impl Network {
    fn parse(text: &str) -> Option<Self> {
        let (address, bits) = text.split_once('/')?;
        let bits = bits.parse::<u32>().ok().filter(|bits| *bits <= 32)?;
        let mask = u32::MAX.checked_shl(32 - bits).unwrap_or(0);
        Some(Self { address: address.parse::<Ipv4Addr>().ok()?.to_bits() & mask, mask })
    }

    /// 不是 IPv4 位址的字串不屬於任何網段。
    fn contains(self, ip: &str) -> bool {
        ip.parse::<Ipv4Addr>().is_ok_and(|ip| ip.to_bits() & self.mask == self.address)
    }
}

fn invalid_network(text: &str) -> FunctionError {
    let message = format!("`{text}` 不是 IPv4 網段，寫法例如 `10.0.0.0/8`");
    FunctionError::Argument { index: 1, message }
}

impl Function for IpIn {
    fn signature(&self) -> Signature {
        Signature::new("ip_in").overload([Type::String, Type::String], Type::Bool)
    }

    /// 網段不是常數（例如來自欄位）時，每次呼叫都要解析。
    fn call<'a>(&self, _cx: &CallCx<'_>, args: &[Value<'a>]) -> Result<Value<'a>, FunctionError> {
        let [Value::Str(ip), Value::Str(network)] = args else {
            unreachable!("參數的個數與型別已依 signature 檢查")
        };
        let network = Network::parse(network).ok_or_else(|| invalid_network(network))?;
        Ok(Value::Bool(network.contains(ip)))
    }

    /// 網段是常數時，編譯規則就解析好；寫錯會是編譯錯誤，不必等到有資料才發現。
    fn specialize(
        &self,
        consts: &[Option<Value<'static>>],
    ) -> Result<Option<Arc<dyn Function>>, FunctionError> {
        let [_, Some(Value::Str(network))] = consts else { return Ok(None) };
        let network = Network::parse(network).ok_or_else(|| invalid_network(network))?;
        Ok(Some(Arc::new(IpInNetwork(network))))
    }
}

impl Function for IpInNetwork {
    fn signature(&self) -> Signature {
        IpIn.signature()
    }

    fn call<'a>(&self, _cx: &CallCx<'_>, args: &[Value<'a>]) -> Result<Value<'a>, FunctionError> {
        let [Value::Str(ip), _] = args else {
            unreachable!("參數的個數與型別已依 signature 檢查")
        };
        Ok(Value::Bool(self.0.contains(ip)))
    }
}

/// `xs.percentile(x, 值, 95)`：第 n 百分位數，取最接近的那個值。
struct Percentile;

impl Aggregate for Percentile {
    /// 百分位與目前收到的值。
    type State = (f64, Vec<f64>);

    /// 第一個參數是每個元素的值，其餘是額外參數。
    fn signature(&self) -> Signature {
        Signature::new("percentile").overload([Type::Float, Type::Float], Type::Float)
    }

    fn init(&self, _cx: &CallCx<'_>, extra: &[Value<'_>]) -> Result<Self::State, FunctionError> {
        match extra {
            [Value::Float(rank)] if (0.0..=100.0).contains(rank) => Ok((*rank, Vec::new())),
            _ => Err(FunctionError::Failed("percentile must be between 0 and 100".into())),
        }
    }

    fn step(&self, state: &mut Self::State, item: Value<'_>) -> Result<(), FunctionError> {
        if let Value::Float(value) = item {
            state.1.push(value);
        }
        Ok(())
    }

    /// 空集合也會呼叫，和內建的 `avg` 一樣回傳 0。
    fn finish(&self, (rank, mut values): Self::State) -> Result<Value<'static>, FunctionError> {
        values.sort_by(f64::total_cmp);
        let index = rank / 100.0 * values.len().saturating_sub(1) as f64;
        Ok(Value::Float(values.get(index.round() as usize).copied().unwrap_or(0.0)))
    }
}

const RULES: &str = r#"
- id: unusual-export
  message: acme.AuditEvent
  let:
    usual: prev.percentile(p, p.bytes_out, 90)
  when: '!ip_in(last.params["ip"], "10.0.0.0/8") && last.bytes_out > usual * 2'
  emit:
    ip: last.params["ip"]
    usual: usual
"#;

const TYPO: &str = r#"
- id: typo
  when: ip_in(last.params["ip"], "10.0.0.0/99")
"#;

fn main() -> Result<(), Box<dyn Error>> {
    let files = protox::compile(["acme.proto"], ["tests/fixtures"])?;
    let pool = DescriptorPool::from_file_descriptor_set(files)?;
    let schema = Schema::from_descriptor_pool(pool.clone(), &["acme.AuditEvent"])?;
    let env = Env::builder().schema(schema).function(IpIn).aggregate(Percentile).build()?;

    let rules: Vec<Rule> = serde_yaml_ng::from_str(RULES)?;
    let engine = Engine::new(env.clone(), rules)?;

    let descriptor = pool.get_message_by_name("acme.AuditEvent").ok_or("missing message type")?;
    let mut batch = Vec::new();
    for (ip, bytes_out) in
        [("10.1.2.3", 100), ("10.1.2.3", 300), ("10.9.9.9", 200), ("203.0.113.7", 5000)]
    {
        let json = serde_json::json!({ "params": { "ip": ip }, "bytesOut": bytes_out });
        batch.push(DynamicMessage::deserialize(descriptor.clone(), json)?);
    }
    let result = engine.eval(&batch, &EvalOptions::new())?;
    println!("{}\n", serde_json::to_string_pretty(&result)?);

    // 自訂函數的錯誤和內建函數一樣，會標在有問題的參數上
    if let Err(errors) = env.compile(serde_yaml_ng::from_str(TYPO)?) {
        println!("{errors}");
    }
    Ok(())
}
