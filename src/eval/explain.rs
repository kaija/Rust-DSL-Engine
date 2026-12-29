//! 說明一條規則為什麼命中或沒命中。
//!
//! 使用與一般求值相同的 [`Evaluator`]，只是多了記錄過程的追蹤器，因此結論一定相同。

use std::{borrow::Cow, fmt, sync::Arc};

use super::{Evaluator, Fault, Input, Part, Tracer, rule::Hit};
use crate::{
    check::{
        ir::{Collect, CollectOp, Kind, Lambda, Node, Ty},
        rule::CompiledRule,
    },
    error::{RuleError, RuleErrorKind, Section},
    schema::{EnumDef, Schema},
    syntax::{lexer::tokenize, span::Span},
    value::{Value, enum_name},
};

/// 每次走訪集合時，保留明細的元素個數。
const MAX_ELEMENTS: usize = 10;
/// 整份說明保留明細的元素總數，避免多層 lambda 相乘。
const MAX_TOTAL_ELEMENTS: usize = 1000;
/// 原始碼片段與字串值顯示的字元數。
const MAX_TEXT: usize = 200;

/// 一條規則的求值過程，由 [`Engine::explain`](crate::Engine::explain) 取得。`Display`
/// 會輸出縮排的文字。
///
/// ```
/// # use std::borrow::Cow;
/// # use protorule::{FieldDef, Record, RecordError, Schema, Type, Value};
/// # struct Order(f64);
/// # impl Record for Order {
/// #     fn type_name(&self) -> Cow<'_, str> { "shop.Order".into() }
/// #     fn get<'a>(&'a self, _: &'a FieldDef) -> Result<Option<Value<'a>>, RecordError> {
/// #         Ok(Some(Value::Float(self.0)))
/// #     }
/// # }
/// # let schema = Schema::builder()
/// #     .message("shop.Order", vec![FieldDef::new("amount", 1, Type::Float)])
/// #     .root("shop.Order")
/// #     .build()?;
/// use protorule::{Engine, Env, EvalOptions, Rule};
///
/// let rule = Rule { id: "big".into(), when: "last.amount > 1000".into(), ..Rule::default() };
/// let engine = Engine::new(Env::builder().schema(schema).build()?, vec![rule])?;
/// let explanation = engine.explain("big", &[Order(800.0)], &EvalOptions::new())?;
/// assert_eq!(
///     explanation.to_string().trim(),
///     "big: MISS\nwhen: last.amount > 1000 → false\n  last.amount → 800.0",
/// );
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone, Debug, serde::Serialize)]
#[non_exhaustive]
pub struct Explanation {
    /// 規則 id
    pub rule_id: Arc<str>,
    /// 結論，與一般求值相同
    pub outcome: Outcome,
    /// 同組 record 在 batch 的索引；沒有用到 `prev` 或 `records` 時為 `None`
    pub group: Option<Vec<usize>>,
    /// 有求值的段落，依 `when`、`emit`、`evidence`、`let`、`group_by` 排列。
    /// 規則不適用於這個型別時為空
    pub sections: Vec<ExplainSection>,
}

/// 規則的結論。
#[derive(Clone, Debug, serde::Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Outcome {
    /// 命中
    Hit(Hit),
    /// 沒有命中
    Miss,
    /// 求值失敗
    Error(RuleError),
}

/// 一個段落的求值過程。
#[derive(Clone, Debug, serde::Serialize)]
#[non_exhaustive]
pub struct ExplainSection {
    /// 哪個段落
    pub section: Section,
    /// 整段運算式
    pub root: ExplainNode,
}

/// 一個運算式節點。
///
/// 常數、`last`、`prev`、`records` 這類本身就看得懂的部分不會出現在 `children`。
#[derive(Clone, Debug, serde::Serialize)]
#[non_exhaustive]
pub struct ExplainNode {
    /// 對應的原始碼片段。換行併成空白，太長時截斷
    pub source: String,
    /// lambda 主體是對哪個元素求值，例如 `p = #3`；`#3` 是 batch 的索引，
    /// message 裡的 list 則寫成 `i = acme.Item[0]`
    #[serde(skip_serializing_if = "Option::is_none")]
    pub element: Option<String>,
    /// 結果
    pub result: NodeResult,
    /// 以 lambda 走訪集合的統計
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scan: Option<Scan>,
    /// 內層的運算式
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<ExplainNode>,
}

/// 節點的結果。
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum NodeResult {
    /// 值的文字表示。record 寫成 `#索引`
    Value(String),
    /// 這個 message type 沒有這個欄位，讀成預設值
    Missing(String),
    /// 沒有求值：短路、沒走到的分支，或前面已經出錯
    Skipped,
    /// 內層出錯，所以沒有結果
    Aborted,
    /// 錯誤發生在這裡
    Error(RuleErrorKind),
}

/// 走訪集合的統計。
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[non_exhaustive]
pub struct Scan {
    /// 走訪的元素個數；`any`、`all` 找到答案就會停
    pub visited: usize,
    /// 條件成立的個數；lambda 不是條件時為 `None`
    pub matched: Option<usize>,
    /// 走訪過但沒有列在 `children` 的個數
    pub omitted: usize,
}

/// 求值一條規則並記錄過程。
pub(crate) fn explain_rule(rule: &CompiledRule, input: Input<'_>, schema: &Schema) -> Explanation {
    let mut evaluator = Evaluator::new(input, rule, Recorder::new(rule, schema));
    let outcome = match evaluator.run() {
        Ok(Some(hit)) => Outcome::Hit(hit),
        Ok(None) => Outcome::Miss,
        Err(error) => Outcome::Error(*error),
    };
    let group = evaluator.prev.as_ref().map(|prev| {
        let index = |item| match item {
            Ok(Value::Message(message)) => message.index().map(|index| index as usize),
            _ => None,
        };
        prev.iter().filter_map(index).chain([input.batch.len().saturating_sub(1)]).collect()
    });
    let sections = evaluator.tracer.finish();
    Explanation { rule_id: rule.id.clone(), outcome, group, sections }
}

impl Explanation {
    /// 規則不適用於這個 message type。
    pub(crate) fn not_applicable(rule_id: &str) -> Self {
        Self { rule_id: rule_id.into(), outcome: Outcome::Miss, group: None, sections: Vec::new() }
    }
}

/// 把求值過程組成樹。
struct Recorder<'r> {
    rule: &'r CompiledRule,
    schema: &'r Schema,
    sections: Vec<ExplainSection>,
    /// 正在求值的段落，由外到內
    parts: Vec<Part>,
    /// 正在求值的段落、節點與元素，由外到內
    stack: Vec<Frame>,
    /// 已保留明細的元素個數
    kept: usize,
}

/// 還沒求值完的段落、節點或元素。
struct Frame {
    label: Option<String>,
    /// 段落與元素只有一個內層節點，不論多簡單都要留下
    keeps_plain: bool,
    children: Vec<ExplainNode>,
    /// 已求值的直接子節點個數，以及最後一個的位置
    evaluated: usize,
    last: Span,
    /// 內層出錯
    failed: bool,
    visited: usize,
    matched: usize,
    omitted: usize,
    /// 進入時的 [`Recorder::kept`]，明細被丟掉時還原
    kept_before: usize,
    /// 元素在進入時就佔到名額；等離開才算的話，內層會先把名額用完
    reserved: bool,
}

impl Tracer for Recorder<'_> {
    fn enter_part(&mut self, part: Part, msg: usize) {
        let label = matches!(part, Part::GroupBy(_)).then(|| format!("msg = #{msg}"));
        self.parts.push(part);
        self.push(label, true);
    }

    fn exit_part(&mut self) {
        let (Some(part), Some(mut frame)) = (self.parts.pop(), self.stack.pop()) else { return };
        if let Some(outer) = self.stack.last_mut() {
            outer.failed |= frame.failed;
        }
        let section = part.section(self.rule);
        // 每一筆都會求值分組 key，只留最後一筆與出錯的那筆
        let repeated = matches!(part, Part::GroupBy(_))
            && !frame.failed
            && self.sections.iter().any(|known| known.section == section);
        if repeated {
            self.kept = frame.kept_before;
        } else if let Some(mut root) = frame.children.pop() {
            root.element = frame.label;
            self.sections.push(ExplainSection { section, root });
        }
    }

    fn enter(&mut self, _: &Node) {
        self.push(None, false);
    }

    fn exit(&mut self, node: &Node, result: &Result<Value<'_>, Fault>) {
        let Some(mut frame) = self.stack.pop() else { return };
        let keeps_plain = self.stack.last().is_some_and(|parent| parent.keeps_plain);
        let recorded = if result.is_ok() && is_plain(node) && !keeps_plain {
            None
        } else if is_implicit(node) && !frame.children.is_empty() {
            frame.children.pop()
        } else {
            Some(self.record(node, result, frame))
        };
        if let Some(parent) = self.stack.last_mut() {
            parent.evaluated += 1;
            parent.last = node.span;
            parent.failed |= result.is_err();
            parent.children.extend(recorded);
        }
    }

    fn enter_element(&mut self, lambda: &Lambda, element: &Value<'_>) {
        let label = lambda.param.as_ref().map(|param| {
            let element = match element {
                // message 裡的 list，元素只能用位置分辨
                Value::Message(message) if message.index().is_none() => {
                    let position = self.stack.last().map_or(0, |parent| parent.visited);
                    format!("{}[{position}]", lambda.elem)
                }
                element => describe(element, self.enumeration(&lambda.elem)),
            };
            format!("{param} = {element}")
        });
        let position = self.stack.last().map_or(0, |parent| parent.visited);
        // 沒有參數名稱的是檢查器補上的轉型，只有出錯時需要說明
        let reserved = label.is_some() && position < MAX_ELEMENTS && self.kept < MAX_TOTAL_ELEMENTS;
        self.push(label, true);
        if let Some(frame) = self.stack.last_mut() {
            frame.reserved = reserved;
        }
        self.kept += usize::from(reserved);
    }

    fn exit_element(&mut self, collect: &Collect, result: &Result<Value<'_>, Fault>) {
        let Some(mut frame) = self.stack.pop() else { return };
        let Some(parent) = self.stack.last_mut() else { return };
        parent.visited += 1;
        parent.failed |= frame.failed;
        let result = match result {
            Ok(Value::Bool(result)) => Some(*result),
            _ => None,
        };
        parent.matched += usize::from(result == Some(true));
        // 讓 `any`、`all` 停下來的元素就是答案，一定要留下
        let decisive = match collect.op {
            CollectOp::Any => result == Some(true),
            CollectOp::All => result == Some(false),
            _ => false,
        };
        if frame.reserved || frame.failed || (decisive && frame.label.is_some()) {
            self.kept += usize::from(!frame.reserved);
            if let Some(mut body) = frame.children.pop() {
                body.element = frame.label;
                parent.children.push(body);
            }
        } else {
            self.kept = frame.kept_before;
            parent.omitted += 1;
        }
    }
}

impl<'r> Recorder<'r> {
    fn new(rule: &'r CompiledRule, schema: &'r Schema) -> Self {
        Self { rule, schema, sections: Vec::new(), parts: Vec::new(), stack: Vec::new(), kept: 0 }
    }

    fn push(&mut self, label: Option<String>, keeps_plain: bool) {
        self.stack.push(Frame {
            label,
            keeps_plain,
            children: Vec::new(),
            evaluated: 0,
            last: Span::default(),
            failed: false,
            visited: 0,
            matched: 0,
            omitted: 0,
            kept_before: self.kept,
            reserved: false,
        });
    }

    fn enumeration(&self, ty: &Ty) -> Option<&'r EnumDef> {
        ty.enumeration(self.schema).map(AsRef::as_ref)
    }

    fn source(&self, span: Span) -> String {
        let source = self.parts.last().map_or("", |part| &part.expr(self.rule).source);
        let line = one_line(span.text(source));
        match shortened(&line) {
            Some(start) => format!("{start}…"),
            None => line.into_owned(),
        }
    }

    fn record(&self, node: &Node, result: &Result<Value<'_>, Fault>, frame: Frame) -> ExplainNode {
        let mut children = frame.children;
        let skipped = |node: &Node| ExplainNode {
            source: self.source(node.span),
            element: None,
            result: NodeResult::Skipped,
            scan: None,
            children: Vec::new(),
        };
        match &node.kind {
            Kind::And(items) | Kind::Or(items) => {
                let rest = items.iter().skip(frame.evaluated).filter(|item| !is_plain(item));
                children.extend(rest.map(skipped));
            }
            Kind::Conditional(_, yes, no) => {
                let took = |branch: &Node| frame.evaluated == 2 && frame.last == branch.span;
                // 沒走到的分支也依書寫順序排列
                if !took(yes) && !is_plain(yes) {
                    let position = children.len() - usize::from(took(no) && !is_plain(no));
                    children.insert(position, skipped(yes));
                }
                if !took(no) && !is_plain(no) {
                    children.push(skipped(no));
                }
            }
            _ => {}
        }
        let result = match result {
            Err(_) if frame.failed => NodeResult::Aborted,
            Err(fault) => NodeResult::Error(fault.kind.clone()),
            Ok(value) => {
                let text = describe(value, self.enumeration(&node.ty));
                match node.kind {
                    Kind::Missing(_) => NodeResult::Missing(text),
                    _ => NodeResult::Value(text),
                }
            }
        };
        let scan = match &node.kind {
            Kind::Collect(collect) if has_parameter(collect) => Some(Scan {
                visited: frame.visited,
                matched: matches!(
                    collect.op,
                    CollectOp::Count | CollectOp::Any | CollectOp::All | CollectOp::Filter
                )
                .then_some(frame.matched),
                omitted: frame.omitted,
            }),
            _ => None,
        };
        ExplainNode { source: self.source(node.span), element: None, result, scan, children }
    }

    /// 結論在前，引用到的定義在後。
    fn finish(self) -> Vec<ExplainSection> {
        let mut sections = self.sections;
        sections.sort_by_key(|item| match item.section {
            Section::When => 0,
            Section::Emit(_) => 1,
            Section::Evidence => 2,
            Section::Let(_) => 3,
            _ => 4,
        });
        sections
    }
}

fn has_parameter(collect: &Collect) -> bool {
    collect.lambda.as_ref().is_some_and(|lambda| lambda.param.is_some())
}

/// 看原始碼就知道是什麼，不必列出來的節點。
fn is_plain(node: &Node) -> bool {
    match &node.kind {
        Kind::Const(_) | Kind::Last | Kind::Prev | Kind::Records | Kind::Msg | Kind::Local(_) => {
            true
        }
        // `last.geo.country` 只需要顯示整個路徑的值
        Kind::Field { base, .. } => matches!(node.ty, Ty::Message(_)) && is_plain(base),
        Kind::ToFloat(inner) | Kind::EnumName(_, inner) => is_implicit(node) && is_plain(inner),
        _ => false,
    }
}

/// 檢查器補上的轉型，原始碼裡沒有。
fn is_implicit(node: &Node) -> bool {
    match &node.kind {
        Kind::ToFloat(inner) | Kind::EnumName(_, inner) => inner.span == node.span,
        _ => false,
    }
}

/// 多行的運算式併成一行，並拿掉註解。
fn one_line(source: &str) -> Cow<'_, str> {
    if !source.contains('\n') {
        return source.into();
    }
    let Ok(tokens) = tokenize(source, source.len()) else { return source.into() };
    let mut line = String::new();
    let mut end = 0;
    for token in &tokens {
        if token.span.start > end && end > 0 && token.span.end > token.span.start {
            line.push(' ');
        }
        line.push_str(token.span.text(source));
        end = token.span.end;
    }
    line.into()
}

/// 超過 [`MAX_TEXT`] 時回傳開頭的部分。
fn shortened(text: &str) -> Option<&str> {
    text.char_indices().nth(MAX_TEXT).map(|(end, _)| &text[..end])
}

fn describe(value: &Value<'_>, enumeration: Option<&EnumDef>) -> String {
    match value {
        Value::Str(text) => match shortened(text) {
            Some(start) => format!("{start:?}…"),
            None => format!("{text:?}"),
        },
        Value::UInt(value) => value.to_string(),
        Value::Bytes(value) => format!("{} bytes", value.len()),
        Value::Enum(number) => enum_name(*number, enumeration),
        Value::Message(message) => match message.index() {
            Some(index) => format!("#{index}"),
            None => format!("{message:?}"),
        },
        Value::List(list) => {
            let mut items: Vec<_> = list
                .iter()
                .take(MAX_ELEMENTS)
                .map(|item| match item {
                    Ok(item) => describe(&item, enumeration),
                    Err(error) => format!("({error})"),
                })
                .collect();
            if list.len() > MAX_ELEMENTS {
                items.push(format!("… 共 {} 個", list.len()));
            }
            format!("[{}]", items.join(", "))
        }
        other => format!("{other:?}"),
    }
}

impl fmt::Display for Explanation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.outcome {
            Outcome::Hit(_) => writeln!(f, "{}: HIT", self.rule_id)?,
            Outcome::Miss => writeln!(f, "{}: MISS", self.rule_id)?,
            Outcome::Error(error) => {
                let RuleError { section, line, column, kind, .. } = error;
                writeln!(f, "{}: ERROR", self.rule_id)?;
                writeln!(f, "{section} 第 {line} 行第 {column} 欄：{kind}")?;
            }
        }
        if self.sections.is_empty() && matches!(self.outcome, Outcome::Miss) {
            writeln!(f, "這條規則不適用於這個 message type")?;
        }
        if let Some(group) = &self.group {
            let shown: Vec<_> =
                group.iter().take(MAX_ELEMENTS).map(|index| format!("#{index}")).collect();
            let rest = if group.len() > shown.len() { " …" } else { "" };
            writeln!(f, "同組 {} 筆：{}{rest}", group.len(), shown.join(" "))?;
        }
        for ExplainSection { section, root } in &self.sections {
            let element = root.element.as_ref().map(|element| format!("（{element}）"));
            write!(f, "{section}{}: {}", element.unwrap_or_default(), root.source)?;
            root.write_rest(f, 1)?;
        }
        Ok(())
    }
}

impl ExplainNode {
    /// 寫出結果與內層節點；這一行的開頭已經寫好。
    fn write_rest(&self, f: &mut fmt::Formatter<'_>, depth: usize) -> fmt::Result {
        match &self.result {
            NodeResult::Value(value) => write!(f, " → {value}")?,
            NodeResult::Missing(value) => {
                write!(f, " → {value}（這個型別沒有此欄位，讀成預設值）")?;
            }
            NodeResult::Skipped => f.write_str("（沒有求值）")?,
            NodeResult::Aborted => f.write_str("（內層出錯）")?,
            NodeResult::Error(kind) => write!(f, " → 錯誤：{kind}")?,
        }
        if let Some(Scan { visited, matched, .. }) = self.scan {
            match matched {
                Some(matched) => write!(f, "（走訪 {visited} 個，{matched} 個成立）")?,
                None => write!(f, "（走訪 {visited} 個）")?,
            }
        }
        writeln!(f)?;
        let indent = "  ".repeat(depth);
        for child in &self.children {
            // 主體的原始碼在上一層已經看得到
            write!(f, "{indent}{}", child.element.as_ref().unwrap_or(&child.source))?;
            child.write_rest(f, depth + 1)?;
        }
        match self.scan {
            Some(Scan { omitted: omitted @ 1.., .. }) => {
                writeln!(f, "{indent}… 另外 {omitted} 個沒有列出")
            }
            _ => Ok(()),
        }
    }
}
