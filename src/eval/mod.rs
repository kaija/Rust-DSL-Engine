//! IR 求值。

mod collection;
pub(crate) mod explain;
mod ops;
#[cfg(all(test, feature = "prost-reflect"))]
mod properties;
pub(crate) mod rule;
#[cfg(test)]
pub(crate) mod tests;

use jiff::{Timestamp, tz::TimeZone};

use crate::{
    check::{
        ir::{Collect, Kind, Lambda, Node},
        rule::{CompiledExpr, CompiledRule},
    },
    env::Limits,
    error::{RuleErrorKind, Section},
    functions::CallCx,
    record::Record,
    schema::Type,
    syntax::{ast::BinaryOp, span::Span},
    value::{Key, ListRef, MessageRef, Value, enum_name, read_field},
};

/// 觀察求值過程。每個 `enter` 都有對應的 `exit`，出錯時也一樣。
pub(crate) trait Tracer {
    /// 開始求值一個段落，可能發生在另一段求值到一半時。`msg` 是分組正在處理的那筆
    fn enter_part(&mut self, _part: Part, _msg: usize) {}
    fn exit_part(&mut self) {}
    fn enter(&mut self, _node: &Node) {}
    fn exit(&mut self, _node: &Node, _result: &Result<Value<'_>, Fault>) {}
    /// 開始對集合的一個元素求值 lambda
    fn enter_element(&mut self, _lambda: &Lambda, _element: &Value<'_>) {}
    fn exit_element(&mut self, _collect: &Collect, _result: &Result<Value<'_>, Fault>) {}
}

/// 一般求值使用，不記錄任何東西。
pub(crate) struct NoTrace;

impl Tracer for NoTrace {}

/// 求值失敗的位置與原因。
#[derive(Debug)]
pub(crate) struct Fault {
    pub(crate) span: Span,
    pub(crate) kind: RuleErrorKind,
    /// 錯誤所在的段落；還不知道時由呼叫端補上
    pub(crate) part: Option<Part>,
}

/// 規則中的一段運算式。
#[derive(Clone, Copy, Debug)]
pub(crate) enum Part {
    /// 第幾個 `group_by`
    GroupBy(usize),
    /// 第幾個 `let`，依相依順序
    Let(usize),
    When,
    /// 第幾個 `emit`，依相依順序
    Emit(usize),
    Evidence,
}

impl Part {
    pub(crate) fn section(self, rule: &CompiledRule) -> Section {
        match self {
            Self::GroupBy(index) => Section::GroupBy(index),
            Self::Let(index) => Section::Let(rule.lets[index].0.to_string()),
            Self::When => Section::When,
            Self::Emit(index) => Section::Emit(rule.emit[index].0.to_string()),
            Self::Evidence => Section::Evidence,
        }
    }

    pub(crate) fn expr(self, rule: &CompiledRule) -> &CompiledExpr {
        match self {
            Self::GroupBy(index) => &rule.group_by[index],
            Self::Let(index) => &rule.lets[index].1,
            Self::When => &rule.when,
            Self::Emit(index) => &rule.emit[index].1,
            // 沒寫 `evidence` 的規則不會求值這一段
            Self::Evidence => rule.evidence.as_ref().unwrap_or(&rule.when),
        }
    }
}

impl Fault {
    /// 標記所在的段落；已經標記過的保留最內層的。
    fn within(self, part: Part) -> Self {
        Self { part: self.part.or(Some(part)), ..self }
    }

    fn new(span: Span, kind: impl Into<RuleErrorKind>) -> Self {
        Self { span, kind: kind.into(), part: None }
    }

    /// 值與型別檢查的結果不符。讀取資料與函數回傳時都已擋下，正常不會發生。
    fn mismatch(span: Span) -> Self {
        Self::new(span, RuleErrorKind::Record("unexpected kind of value".into()))
    }
}

/// 一次求值的輸入，所有規則共用。
#[derive(Clone, Copy)]
pub(crate) struct Input<'a> {
    pub(crate) batch: &'a [&'a dyn Record],
    pub(crate) now: Timestamp,
    pub(crate) tz: &'a TimeZone,
    pub(crate) limits: &'a Limits,
}

/// 一條規則一次求值的狀態。
pub(crate) struct Evaluator<'a, T> {
    input: Input<'a>,
    rule: &'a CompiledRule,
    /// 剩餘步數，各段落共用
    steps: u64,
    /// `group_by` 目前處理的那筆
    msg: usize,
    locals: Vec<Value<'a>>,
    /// 已經求值的 `let`
    lets: Vec<Option<Value<'a>>>,
    emits: Vec<Value<'a>>,
    /// 最後一筆的分組 key
    key: Option<Vec<Value<'a>>>,
    prev: Option<ListRef<'a>>,
    records: Option<ListRef<'a>>,
    tracer: T,
}

impl<'a, T: Tracer> Evaluator<'a, T> {
    pub(crate) fn new(input: Input<'a>, rule: &'a CompiledRule, tracer: T) -> Self {
        Self {
            steps: input.limits.max_steps,
            input,
            rule,
            msg: 0,
            locals: Vec::new(),
            lets: vec![None; rule.lets.len()],
            emits: Vec::new(),
            key: None,
            prev: None,
            records: None,
            tracer,
        }
    }

    fn step(&mut self, span: Span) -> Result<(), Fault> {
        self.steps =
            self.steps.checked_sub(1).ok_or_else(|| Fault::new(span, RuleErrorKind::StepLimit))?;
        Ok(())
    }

    fn eval(&mut self, node: &'a Node) -> Result<Value<'a>, Fault> {
        self.tracer.enter(node);
        let result = match self.step(node.span) {
            Ok(()) => self.eval_kind(node),
            Err(fault) => Err(fault),
        };
        self.tracer.exit(node, &result);
        result
    }

    /// 求值一整段運算式。
    ///
    /// 可能在另一段的 lambda 內第一次用到，兩邊的區域變數編號不能混用。
    fn eval_part(&mut self, part: Part) -> Result<Value<'a>, Fault> {
        let rule = self.rule;
        let locals = std::mem::take(&mut self.locals);
        self.tracer.enter_part(part, self.msg);
        let value = self.eval(&part.expr(rule).root);
        self.tracer.exit_part();
        self.locals = locals;
        value.map_err(|fault| fault.within(part))
    }

    fn eval_kind(&mut self, node: &'a Node) -> Result<Value<'a>, Fault> {
        let fail = |kind| Fault::new(node.span, kind);
        Ok(match &node.kind {
            Kind::Const(value) | Kind::Missing(value) => value.borrowed(),
            Kind::Last => self.record(self.input.batch.len().saturating_sub(1)),
            Kind::Msg => self.record(self.msg),
            Kind::Prev => Value::List(self.prev(node.span)?),
            Kind::Records => Value::List(self.records(node.span)?),
            Kind::Local(slot) => {
                self.locals.get(*slot).cloned().ok_or_else(|| Fault::mismatch(node.span))?
            }
            Kind::Let(index) => self.definition(*index)?,
            Kind::Emit(index) => {
                self.emits.get(*index).cloned().ok_or_else(|| Fault::mismatch(node.span))?
            }
            Kind::Field { base, field, default } => {
                let message = self.eval_message(base)?;
                read_field(&message, field, default).map_err(|e| fail(e.into()))?
            }
            Kind::Index { default, .. } | Kind::Entry { default, .. } => {
                self.lookup(node)?.unwrap_or_else(|| default.borrowed())
            }
            Kind::Has(inner) => Value::Bool(self.lookup(inner)?.is_some()),
            Kind::ToFloat(inner) => match self.eval(inner)? {
                Value::Int(v) => Value::Float(v as f64),
                Value::UInt(v) => Value::Float(v as f64),
                _ => return Err(Fault::mismatch(node.span)),
            },
            Kind::Not(inner) => Value::Bool(!self.eval_bool(inner)?),
            Kind::Negate(inner) => ops::negate(self.eval(inner)?).map_err(fail)?,
            Kind::And(items) => {
                for item in items {
                    if !self.eval_bool(item)? {
                        return Ok(Value::Bool(false));
                    }
                }
                Value::Bool(true)
            }
            Kind::Or(items) => {
                for item in items {
                    if self.eval_bool(item)? {
                        return Ok(Value::Bool(true));
                    }
                }
                Value::Bool(false)
            }
            Kind::Binary(op, left, right) => {
                let (left, right) = (self.eval(left)?, self.eval(right)?);
                match op {
                    BinaryOp::In => Value::Bool(self.contains(node.span, &left, &right)?),
                    BinaryOp::Add
                    | BinaryOp::Sub
                    | BinaryOp::Mul
                    | BinaryOp::Div
                    | BinaryOp::Rem => {
                        let limit = self.input.limits.max_string_len;
                        ops::arithmetic(*op, left, right, limit).map_err(fail)?
                    }
                    _ => Value::Bool(ops::comparison(*op, &left, &right)),
                }
            }
            Kind::Conditional(condition, yes, no) => {
                let branch = if self.eval_bool(condition)? { yes } else { no };
                self.eval(branch)?
            }
            Kind::List(items) => {
                let items: Result<Vec<_>, _> = items.iter().map(|item| self.eval(item)).collect();
                Value::List(ListRef::from_values(items?))
            }
            Kind::Call { function, args, ret } => {
                let args: Result<Vec<_>, _> = args.iter().map(|arg| self.eval(arg)).collect();
                let value = function.0.call(&self.call_cx(), &args?).map_err(|e| fail(e.into()))?;
                self.accept(node.span, value, ret)?
            }
            Kind::Collect(collect) => self.collect(node, collect)?,
            Kind::Convert(target, inner) => {
                ops::convert(*target, self.eval(inner)?).map_err(fail)?
            }
            Kind::EnumName(def, inner) => match self.eval(inner)? {
                Value::Enum(number) => Value::Str(enum_name(number, Some(def)).into()),
                _ => return Err(Fault::mismatch(node.span)),
            },
            Kind::Length(inner) => {
                let length = match self.eval(inner)? {
                    Value::Str(v) => v.chars().count(),
                    Value::Bytes(v) => v.len(),
                    Value::List(v) => v.len(),
                    Value::Map(v) => v.len(),
                    _ => return Err(Fault::mismatch(node.span)),
                };
                Value::Int(i64::try_from(length).unwrap_or(i64::MAX))
            }
        })
    }

    fn eval_bool(&mut self, node: &'a Node) -> Result<bool, Fault> {
        match self.eval(node)? {
            Value::Bool(value) => Ok(value),
            _ => Err(Fault::mismatch(node.span)),
        }
    }

    fn eval_message(&mut self, node: &'a Node) -> Result<MessageRef<'a>, Fault> {
        match self.eval(node)? {
            Value::Message(message) => Ok(message),
            _ => Err(Fault::mismatch(node.span)),
        }
    }

    /// 欄位、索引或 map 的值；沒有值時為 `None`。
    fn lookup(&mut self, node: &'a Node) -> Result<Option<Value<'a>>, Fault> {
        let found = match &node.kind {
            Kind::Field { base, field, .. } => self.eval_message(base)?.get(field),
            Kind::Index { base, index, .. } => {
                let (base, index) = (self.eval(base)?, self.eval(index)?);
                let index = match index {
                    Value::Int(v) => usize::try_from(v).ok(),
                    Value::UInt(v) => usize::try_from(v).ok(),
                    _ => return Err(Fault::mismatch(node.span)),
                };
                match (base, index) {
                    (Value::List(list), Some(index)) => list.get(index),
                    (Value::List(_), None) => Ok(None),
                    _ => return Err(Fault::mismatch(node.span)),
                }
            }
            Kind::Entry { base, key, .. } => match (self.eval(base)?, self.eval(key)?) {
                (Value::Map(map), key) => map.get(&key),
                _ => return Err(Fault::mismatch(node.span)),
            },
            _ => Ok(None),
        };
        found.map_err(|error| Fault::new(node.span, error))
    }

    fn contains(
        &mut self,
        span: Span,
        needle: &Value<'a>,
        haystack: &Value<'a>,
    ) -> Result<bool, Fault> {
        match haystack {
            Value::Map(map) => {
                Ok(map.get(needle).map_err(|error| Fault::new(span, error))?.is_some())
            }
            Value::List(list) => {
                for item in list.iter() {
                    self.step(span)?;
                    let item = item.map_err(|error| Fault::new(span, error))?;
                    if ops::comparison(BinaryOp::Eq, needle, &item) {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            _ => Err(Fault::mismatch(span)),
        }
    }

    fn call_cx(&self) -> CallCx<'a> {
        let max_string_len = self.input.limits.max_string_len;
        CallCx { now: self.input.now, tz: self.input.tz, max_string_len }
    }

    /// 檢查函數回傳的型別與字串長度。
    fn accept(&self, span: Span, value: Value<'a>, ret: &Type) -> Result<Value<'a>, Fault> {
        if !value.matches(ret) {
            let message = format!("returned a value that is not {ret}");
            return Err(Fault::new(span, RuleErrorKind::Function(message)));
        }
        match &value {
            Value::Str(text) if text.len() > self.input.limits.max_string_len => {
                Err(Fault::new(span, RuleErrorKind::StringLimit))
            }
            _ => Ok(value),
        }
    }

    // ---- 分組 ----

    fn record(&self, index: usize) -> Value<'a> {
        Value::Message(match self.input.batch.get(index) {
            Some(record) => {
                MessageRef::batch_item(*record, u32::try_from(index).unwrap_or(u32::MAX))
            }
            None => MessageRef::empty(),
        })
    }

    /// 同組、不含最後一筆。第一次使用時才建立。
    fn prev(&mut self, span: Span) -> Result<ListRef<'a>, Fault> {
        if let Some(prev) = &self.prev {
            return Ok(prev.clone());
        }
        let key = self.key()?;
        let mut items = Vec::new();
        for index in 0..self.input.batch.len().saturating_sub(1) {
            self.step(span)?;
            if self.in_group(index, &key)? {
                items.push(self.record(index));
            }
        }
        Ok(self.prev.insert(ListRef::from_values(items)).clone())
    }

    /// 同組的全部，最後一筆一定在內。
    fn records(&mut self, span: Span) -> Result<ListRef<'a>, Fault> {
        if let Some(records) = &self.records {
            return Ok(records.clone());
        }
        let mut items = Vec::new();
        for item in self.prev(span)?.iter() {
            items.push(item.map_err(|error| Fault::new(span, error))?);
        }
        items.push(self.record(self.input.batch.len().saturating_sub(1)));
        Ok(self.records.insert(ListRef::from_values(items)).clone())
    }

    /// 最後一筆的分組 key。
    fn key(&mut self) -> Result<Vec<Value<'a>>, Fault> {
        if let Some(key) = &self.key {
            return Ok(key.clone());
        }
        let last = self.input.batch.len().saturating_sub(1);
        let count = self.rule.group_by.len();
        let key: Result<Vec<_>, _> = (0..count).map(|part| self.key_part(last, part)).collect();
        Ok(self.key.insert(key?).clone())
    }

    fn in_group(&mut self, index: usize, key: &[Value<'a>]) -> Result<bool, Fault> {
        for (part, expected) in key.iter().enumerate() {
            if Key::new(&self.key_part(index, part)?) != Key::new(expected) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn key_part(&mut self, index: usize, part: usize) -> Result<Value<'a>, Fault> {
        self.msg = index;
        self.eval_part(Part::GroupBy(part))
    }

    /// `let` 的值。第一次用到時才求值，之後重複使用。
    fn definition(&mut self, index: usize) -> Result<Value<'a>, Fault> {
        if let Some(value) = &self.lets[index] {
            return Ok(value.clone());
        }
        let value = self.eval_part(Part::Let(index))?;
        Ok(self.lets[index].insert(value).clone())
    }
}
