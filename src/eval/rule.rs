//! 單一規則的求值流程：`when`、`emit`、`evidence`。

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use super::{Evaluator, Fault, Input, NoTrace, Part, Tracer};
use crate::{
    check::rule::{CompiledExpr, CompiledRule},
    error::RuleError,
    syntax::span::line_column,
    value::{OwnedValue, Value},
};

/// 規則命中的結果。
#[derive(Clone, Debug, serde::Serialize)]
#[non_exhaustive]
pub struct Hit {
    /// 規則 id
    pub rule_id: Arc<str>,
    /// 規則的 tags
    pub tags: Arc<[String]>,
    /// `group_by` 的值；沒寫 `group_by` 時為空
    pub key: Vec<OwnedValue>,
    /// `emit` 的結果
    pub emit: BTreeMap<Arc<str>, OwnedValue>,
    /// 相關 record 在輸入 batch 的索引，遞增且不重複
    pub evidence: Vec<usize>,
}

/// 對 batch 求值一條規則；沒命中時為 `None`。
pub(crate) fn eval_rule(
    rule: &CompiledRule,
    input: Input<'_>,
) -> Result<Option<Hit>, Box<RuleError>> {
    Evaluator::new(input, rule, NoTrace).run()
}

impl<'a, T: Tracer> Evaluator<'a, T> {
    pub(super) fn run(&mut self) -> Result<Option<Hit>, Box<RuleError>> {
        let rule = self.rule;
        let when = self.eval_part(Part::When);
        match when.map_err(|fault| self.error(fault, Part::When, false))? {
            Value::Bool(true) => {}
            Value::Bool(false) => return Ok(None),
            _ => {
                let fault = Fault::mismatch(rule.when.root.span);
                return Err(self.error(fault, Part::When, false));
            }
        }

        let mut emit = BTreeMap::new();
        for (index, (name, expr)) in rule.emit.iter().enumerate() {
            let part = Part::Emit(index);
            let value = self.eval_part(part).and_then(|value| {
                let owned = owned(&value, expr)?;
                self.emits.push(value);
                Ok(owned)
            });
            emit.insert(name.clone(), value.map_err(|fault| self.error(fault, part, true))?);
        }

        let evidence = match &rule.evidence {
            Some(expr) => {
                self.evidence(expr).map_err(|fault| self.error(fault, Part::Evidence, true))?
            }
            None => vec![self.input.batch.len().saturating_sub(1)],
        };

        let key = self.key().and_then(|key| {
            let parts = key.iter().zip(&rule.group_by).enumerate();
            parts
                .map(|(part, (value, expr))| {
                    owned(value, expr).map_err(|fault| fault.within(Part::GroupBy(part)))
                })
                .collect::<Result<Vec<_>, _>>()
        });
        let key = key.map_err(|fault| self.error(fault, Part::GroupBy(0), true))?;
        Ok(Some(Hit { rule_id: rule.id.clone(), tags: rule.tags.clone(), key, emit, evidence }))
    }

    fn evidence(&mut self, expr: &'a CompiledExpr) -> Result<Vec<usize>, Fault> {
        let mut found = BTreeSet::new();
        let mut add = |value: &Value<'_>| {
            // 空 list 的 `first()` 會得到沒有索引的空 record
            if let Value::Message(message) = value {
                found.extend(message.index().map(|index| index as usize));
            }
        };
        match self.eval_part(Part::Evidence)? {
            Value::List(list) => {
                for item in list.iter() {
                    add(&item.map_err(|error| Fault::new(expr.root.span, error))?);
                }
            }
            value => add(&value),
        }
        Ok(found.into_iter().collect())
    }

    /// 分組與 `let` 的錯誤要指向它們自己，不論是哪個段落觸發的。
    fn error(&self, fault: Fault, part: Part, matched: bool) -> Box<RuleError> {
        let part = fault.part.unwrap_or(part);
        let (line, column) = line_column(&part.expr(self.rule).source, fault.span.start);
        let (rule_id, section) = (self.rule.id.clone(), part.section(self.rule));
        Box::new(RuleError { rule_id, section, line, column, matched, kind: fault.kind })
    }
}

fn owned(value: &Value<'_>, expr: &CompiledExpr) -> Result<OwnedValue, Fault> {
    let span = expr.root.span;
    OwnedValue::from_value(value, expr.enumeration.as_deref())
        .map_err(|error| Fault::new(span, error))?
        .ok_or_else(|| Fault::mismatch(span))
}
