//! 集合運算。

use std::{
    cmp::Ordering,
    collections::{HashMap, HashSet},
};

use jiff::{SignedDuration, Timestamp};

use super::{Evaluator, Fault, Tracer, ops};
use crate::{
    check::ir::{Collect, CollectOp, Node},
    error::RuleErrorKind,
    syntax::span::Span,
    value::{Key, ListRef, Value},
};

/// 正在走訪的集合。
struct Cursor<'a> {
    list: ListRef<'a>,
    collect: &'a Collect,
    span: Span,
    position: usize,
}

/// 元素本身，以及 lambda 的結果；沒有 lambda 時兩者相同。
struct Item<'a> {
    element: Value<'a>,
    result: Value<'a>,
}

impl<'a, T: Tracer> Evaluator<'a, T> {
    pub(super) fn collect(
        &mut self,
        node: &'a Node,
        collect: &'a Collect,
    ) -> Result<Value<'a>, Fault> {
        let span = node.span;
        let Value::List(list) = self.eval(&collect.receiver)? else {
            return Err(Fault::mismatch(span));
        };
        let extra: Result<Vec<_>, _> = collect.extra.iter().map(|arg| self.eval(arg)).collect();
        let extra = extra?;
        let length = list.len();
        let items = Cursor { list, collect, span, position: 0 };
        let default = || collect.default.borrowed();

        match &collect.op {
            CollectOp::Count if collect.lambda.is_none() => count(length, span),
            CollectOp::Count => {
                let matching = self.filter(items)?.len();
                count(matching, span)
            }
            CollectOp::Any => self.find(items, true).map(Value::Bool),
            CollectOp::All => self.find(items, false).map(|found| Value::Bool(!found)),
            CollectOp::Filter => Ok(Value::List(ListRef::from_values(self.filter(items)?))),
            CollectOp::Map => Ok(Value::List(ListRef::from_values(self.results(items)?))),
            CollectOp::First | CollectOp::Last => {
                let index = if matches!(collect.op, CollectOp::First) {
                    Some(0)
                } else {
                    length.checked_sub(1)
                };
                let found = index.map_or(Ok(None), |index| items.list.get(index));
                Ok(found.map_err(|error| Fault::new(span, error))?.unwrap_or_else(default))
            }
            CollectOp::Sum => {
                let mut total = Total::default();
                self.each(items, |item| total.add(&item))?;
                total.sum(&collect.default).map_err(|kind| Fault::new(span, kind))
            }
            CollectOp::Avg => {
                let mut total = Total::default();
                self.each(items, |item| total.add(&item))?;
                total.average(&collect.default).map_err(|kind| Fault::new(span, kind))
            }
            CollectOp::Min => Ok(self.extreme(items, Ordering::Less)?.unwrap_or_else(default)),
            CollectOp::Max => Ok(self.extreme(items, Ordering::Greater)?.unwrap_or_else(default)),
            CollectOp::Unique => {
                let mut seen = HashSet::new();
                let mut values = Vec::new();
                self.each(items, |item| {
                    if Key::new(&item).is_some_and(|key| seen.insert(key)) {
                        values.push(item);
                    }
                })?;
                Ok(Value::List(ListRef::from_values(values)))
            }
            CollectOp::Top => self.top(items, size(&extra, span)?),
            CollectOp::Tail => {
                let position = length.saturating_sub(size(&extra, span)?);
                let values = self.results(Cursor { position, ..items })?;
                Ok(Value::List(ListRef::from_values(values)))
            }
            CollectOp::Busiest => {
                let [Value::Duration(width)] = extra[..] else {
                    return Err(Fault::mismatch(span));
                };
                Ok(Value::List(ListRef::from_values(self.busiest(items, width)?)))
            }
            CollectOp::Custom { aggregate, ret } => {
                let mut items = items;
                let mut fault = None;
                let cx = self.call_cx();
                let result = aggregate.0.run(&cx, &extra, &mut || match self.next(&mut items) {
                    Ok(item) => Ok(item.map(|item| item.result)),
                    Err(error) => {
                        let kind = error.kind.clone();
                        fault = Some(error);
                        Err(kind)
                    }
                });
                // 走訪元素時的錯誤有自己的位置，優先於聚合函數回報的錯誤
                if let Some(fault) = fault {
                    return Err(fault);
                }
                self.accept(span, result.map_err(|kind| Fault::new(span, kind))?, ret)
            }
        }
    }

    fn next(&mut self, items: &mut Cursor<'a>) -> Result<Option<Item<'a>>, Fault> {
        let element =
            items.list.get(items.position).map_err(|error| Fault::new(items.span, error))?;
        let Some(element) = element else { return Ok(None) };
        self.step(items.span)?;
        items.position += 1;
        let result = match &items.collect.lambda {
            Some(lambda) => {
                self.locals.truncate(lambda.slot);
                self.locals.push(element.clone());
                self.tracer.enter_element(lambda, &element);
                let result = self.eval(&lambda.body);
                self.tracer.exit_element(items.collect, &result);
                result?
            }
            None => element.clone(),
        };
        Ok(Some(Item { element, result }))
    }

    fn each(
        &mut self,
        mut items: Cursor<'a>,
        mut visit: impl FnMut(Value<'a>),
    ) -> Result<(), Fault> {
        while let Some(item) = self.next(&mut items)? {
            visit(item.result);
        }
        Ok(())
    }

    fn results(&mut self, items: Cursor<'a>) -> Result<Vec<Value<'a>>, Fault> {
        let mut values = Vec::new();
        self.each(items, |item| values.push(item))?;
        Ok(values)
    }

    fn filter(&mut self, mut items: Cursor<'a>) -> Result<Vec<Value<'a>>, Fault> {
        let mut kept = Vec::new();
        while let Some(item) = self.next(&mut items)? {
            if matches!(item.result, Value::Bool(true)) {
                kept.push(item.element);
            }
        }
        Ok(kept)
    }

    /// 是否有任何一個結果等於 `target`，找到就停。
    fn find(&mut self, mut items: Cursor<'a>, target: bool) -> Result<bool, Fault> {
        while let Some(item) = self.next(&mut items)? {
            if matches!(item.result, Value::Bool(result) if result == target) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// 最小或最大的值，略過 NaN。
    fn extreme(&mut self, items: Cursor<'a>, wanted: Ordering) -> Result<Option<Value<'a>>, Fault> {
        let mut best: Option<Value<'a>> = None;
        self.each(items, |item| {
            let is_nan = matches!(item, Value::Float(v) if v.is_nan());
            let better = best.as_ref().is_none_or(|b| ops::compare(&item, b) == Some(wanted));
            if better && !is_nan {
                best = Some(item);
            }
        })?;
        Ok(best)
    }

    fn top(&mut self, items: Cursor<'a>, limit: usize) -> Result<Value<'a>, Fault> {
        let mut positions = HashMap::new();
        let mut counts: Vec<(Value<'a>, usize)> = Vec::new();
        self.each(items, |item| {
            if let Some(key) = Key::new(&item) {
                let position = *positions.entry(key).or_insert(counts.len());
                match counts.get_mut(position) {
                    Some((_, count)) => *count += 1,
                    None => counts.push((item, 1)),
                }
            }
        })?;
        // 穩定排序，同次數維持首次出現的順序
        counts.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
        let values: Vec<_> = counts.into_iter().take(limit).map(|(value, _)| value).collect();
        Ok(Value::List(ListRef::from_values(values)))
    }

    /// 頭尾相差不超過 `width` 的時段中，元素最多的那一段；一樣多時取最早的。
    /// 維持原本的順序。`width` 是負數時，沒有任何元素符合。
    fn busiest(
        &mut self,
        mut items: Cursor<'a>,
        width: SignedDuration,
    ) -> Result<Vec<Value<'a>>, Fault> {
        let mut elements: Vec<(Timestamp, Value<'a>)> = Vec::new();
        while let Some(item) = self.next(&mut items)? {
            let Value::Timestamp(time) = item.result else {
                return Err(Fault::mismatch(items.span));
            };
            elements.push((time, item.element));
        }
        let mut times: Vec<_> = elements.iter().map(|(time, _)| *time).collect();
        times.sort_unstable();

        let mut best: &[Timestamp] = &[];
        let mut start = 0;
        for (end, time) in times.iter().enumerate() {
            while start <= end && time.duration_since(times[start]) > width {
                start += 1;
            }
            if end + 1 - start > best.len() {
                best = &times[start..=end];
            }
        }
        let (Some(first), Some(last)) = (best.first(), best.last()) else { return Ok(Vec::new()) };
        // 時間相同的元素一定都在同一段，所以只看時間就能挑出來
        elements.retain(|(time, _)| (first..=last).contains(&time));
        Ok(elements.into_iter().map(|(_, element)| element).collect())
    }
}

/// `top` 與 `tail` 的個數。執行期算出負數時視為 0，與超出範圍的索引一樣不算錯誤。
fn size(extra: &[Value<'_>], span: Span) -> Result<usize, Fault> {
    match extra {
        [Value::Int(size)] => Ok(usize::try_from((*size).max(0)).unwrap_or(usize::MAX)),
        _ => Err(Fault::mismatch(span)),
    }
}

fn count(length: usize, span: Span) -> Result<Value<'static>, Fault> {
    let length = i64::try_from(length);
    length.map(Value::Int).map_err(|_| Fault::new(span, RuleErrorKind::Overflow))
}

/// `sum` 與 `avg` 的累加。整數與時長用 i128，最後才檢查範圍。
struct Total {
    count: u32,
    exact: i128,
    float: f64,
    finite: bool,
}

impl Default for Total {
    fn default() -> Self {
        Self { count: 0, exact: 0, float: 0.0, finite: true }
    }
}

impl Total {
    fn add(&mut self, value: &Value<'_>) {
        self.count = self.count.saturating_add(1);
        match value {
            Value::Int(v) => self.exact = self.exact.saturating_add(i128::from(*v)),
            Value::UInt(v) => self.exact = self.exact.saturating_add(i128::from(*v)),
            Value::Duration(v) => self.exact = self.exact.saturating_add(v.as_nanos()),
            Value::Float(v) => {
                self.float += v;
                self.finite &= v.is_finite();
            }
            _ => {}
        }
    }

    /// `zero` 是空集合的結果，也決定輸出型別。
    fn sum(&self, zero: &Value<'static>) -> Result<Value<'static>, RuleErrorKind> {
        let overflow = |_| RuleErrorKind::Overflow;
        Ok(match zero {
            Value::Int(_) => Value::Int(ops::to_int(self.exact)?),
            Value::UInt(_) => Value::UInt(u64::try_from(self.exact).map_err(overflow)?),
            Value::Duration(_) => duration(self.exact)?,
            _ => Value::Float(ops::finite(self.float, self.finite)?),
        })
    }

    fn average(&self, zero: &Value<'static>) -> Result<Value<'static>, RuleErrorKind> {
        if self.count == 0 {
            return Ok(zero.clone());
        }
        if matches!(zero, Value::Duration(_)) {
            return duration(self.exact / i128::from(self.count));
        }
        // 整數與浮點數只會有一種有值
        let total = self.exact as f64 + self.float;
        Ok(Value::Float(ops::finite(total / f64::from(self.count), self.finite)?))
    }
}

fn duration(nanos: i128) -> Result<Value<'static>, RuleErrorKind> {
    SignedDuration::try_from_nanos_i128(nanos).map(Value::Duration).ok_or(RuleErrorKind::Overflow)
}
