//! 集合方法與 lambda 的型別檢查。

use super::{
    expr::{Checker, Local, apply_overload, no_overload, resolve_overload},
    ir::{Collect, CollectOp, Kind, Lambda, Node, Opaque, Ty},
};
use crate::{
    error::{Diag, ErrorCode},
    functions::registry::Callable,
    syntax::{
        KEYWORDS,
        ast::{Expr, ExprKind, Name},
    },
    value::Value,
};

/// 內建方法可用的形式。
struct Form {
    op: CollectOp,
    direct: bool,
    lambda: bool,
    /// 額外參數個數
    extra: usize,
    usage: &'static str,
}

fn form(name: &str) -> Option<Form> {
    let (op, direct, lambda, extra, usage) = match name {
        "count" => (CollectOp::Count, true, true, 0, "`xs.count()` 或 `xs.count(x, 條件)`"),
        "any" => (CollectOp::Any, false, true, 0, "`xs.any(x, 條件)`"),
        "all" => (CollectOp::All, false, true, 0, "`xs.all(x, 條件)`"),
        "filter" => (CollectOp::Filter, false, true, 0, "`xs.filter(x, 條件)`"),
        "map" => (CollectOp::Map, false, true, 0, "`xs.map(x, 運算式)`"),
        "first" => (CollectOp::First, true, false, 0, "`xs.first()`"),
        "last" => (CollectOp::Last, true, false, 0, "`xs.last()`"),
        "sum" => (CollectOp::Sum, true, true, 0, "`xs.sum()` 或 `xs.sum(x, 值)`"),
        "avg" => (CollectOp::Avg, true, true, 0, "`xs.avg()` 或 `xs.avg(x, 值)`"),
        "min" => (CollectOp::Min, true, true, 0, "`xs.min()` 或 `xs.min(x, 值)`"),
        "max" => (CollectOp::Max, true, true, 0, "`xs.max()` 或 `xs.max(x, 值)`"),
        "unique" => (CollectOp::Unique, true, true, 0, "`xs.unique()` 或 `xs.unique(x, 值)`"),
        "top" => (CollectOp::Top, true, true, 1, "`xs.top(n)` 或 `xs.top(x, 值, n)`"),
        "tail" => (CollectOp::Tail, true, false, 1, "`xs.tail(n)`"),
        "busiest" => {
            let usage = "`xs.busiest(時長)` 或 `xs.busiest(x, 時間, 時長)`";
            (CollectOp::Busiest, true, true, 1, usage)
        }
        _ => return None,
    };
    Some(Form { op, direct, lambda, extra, usage })
}

impl Checker<'_> {
    /// `receiver.name(args)`，`elem` 是 receiver 的元素型別。
    pub(super) fn collection(
        &mut self,
        ast: &Expr,
        receiver: Node,
        elem: &Ty,
        path: String,
        name: &Name,
        args: &[Expr],
    ) -> Node {
        let Some(form) = form(&name.text) else {
            return self.custom_aggregate(ast, receiver, elem, path, name, args);
        };
        let is_lambda = form.lambda && args.len() == form.extra + 2;
        if !is_lambda && !(form.direct && args.len() == form.extra) {
            if elem.is_unknown() {
                return Self::failed(ast);
            }
            let message = format!("`{}` 的參數個數不對", name.text);
            let diag = Diag::new(ErrorCode::E007, name.span, message);
            return self.fail(ast, diag.help(format!("寫法是 {}", form.usage)));
        }
        let lambda = if is_lambda { Some(self.lambda(elem, path, args)) } else { None };
        let extra: Vec<_> =
            args[args.len() - form.extra..].iter().map(|arg| self.check(arg)).collect();

        let (item, item_span) = match &lambda {
            Some(lambda) => (lambda.body.ty.clone(), lambda.body.span),
            None => (elem.clone(), name.span),
        };
        let ty = match form.op {
            CollectOp::Count => Ty::Int,
            CollectOp::Any | CollectOp::All => Ty::Bool,
            CollectOp::Filter | CollectOp::Tail | CollectOp::Busiest => receiver.ty.clone(),
            CollectOp::Map | CollectOp::Unique | CollectOp::Top => Ty::list(item.clone()),
            CollectOp::First | CollectOp::Last => elem.clone(),
            CollectOp::Avg if item != Ty::Duration && !item.is_unknown() => Ty::Float,
            _ => item.clone(),
        };
        if item.is_unknown() {
            return self.unresolved(ast, ty);
        }
        let is_predicate = lambda.is_some()
            && matches!(
                form.op,
                CollectOp::Count | CollectOp::Any | CollectOp::All | CollectOp::Filter
            );
        let requirement = match form.op {
            _ if is_predicate => (item == Ty::Bool).then_some(()).ok_or("bool"),
            CollectOp::Sum | CollectOp::Avg => {
                (item.is_numeric() || item == Ty::Duration).then_some(()).ok_or("數值或 duration")
            }
            CollectOp::Min | CollectOp::Max => {
                item.is_ordered().then_some(()).ok_or("數值、string、timestamp 或 duration")
            }
            CollectOp::Busiest => (item == Ty::Timestamp).then_some(()).ok_or("timestamp"),
            CollectOp::Unique | CollectOp::Top => item.is_scalar().then_some(()).ok_or("純量"),
            CollectOp::Map if item == Ty::list(Ty::Undetermined) => Err("型別明確的值"),
            _ => Ok(()),
        };
        if let Err(expected) = requirement {
            let message = format!("`{}` 需要 {expected}，這裡是 {item}", name.text);
            let diag = Diag::new(ErrorCode::E005, item_span, message);
            let is_record = lambda.is_none() && !item.is_scalar();
            let diag = if is_record {
                diag.help(format!("指定要計算的欄位：{}", form.usage))
            } else {
                diag
            };
            return self.fail(ast, diag);
        }

        let (extra_ty, noun) = match form.op {
            CollectOp::Busiest => (Ty::Duration, "時長"),
            _ => (Ty::Int, "個數"),
        };
        let place = format!("`{}` 的{noun}", name.text);
        let mut checked_extra = Vec::with_capacity(extra.len());
        for node in extra {
            let is_negative = match &node.kind {
                Kind::Const(Value::Int(size)) => *size < 0,
                Kind::Const(Value::Duration(width)) => width.is_negative(),
                _ => false,
            };
            if is_negative && node.ty == extra_ty {
                let message = format!("{noun}不可以是負數");
                return self.fail(ast, Diag::new(ErrorCode::E008, node.span, message));
            }
            let Some(node) = self.expect(node, &extra_ty, &place) else {
                return self.unresolved(ast, ty);
            };
            checked_extra.push(node);
        }

        self.collect(ast, ty, form.op, receiver, lambda, checked_extra)
    }

    fn collect(
        &self,
        ast: &Expr,
        ty: Ty,
        op: CollectOp,
        receiver: Node,
        lambda: Option<Lambda>,
        extra: Vec<Node>,
    ) -> Node {
        let default = ty.default_value(&self.env.schema);
        let collect = Collect { op, receiver, lambda, extra, default };
        Self::node(ast, ty, Kind::Collect(collect.into()))
    }

    /// `args` 的前兩個是參數名與主體。
    fn lambda(&mut self, elem: &Ty, path: String, args: &[Expr]) -> Lambda {
        let (binder, body) = (&args[0], &args[1]);
        let name = match &binder.kind {
            ExprKind::Ident(name) => name.clone(),
            ExprKind::Bool(value) => value.to_string(),
            _ => {
                let diag = Diag::new(ErrorCode::E007, binder.span, "第一個參數要是一個名稱");
                self.report(diag.help("例如 `prev.count(p, p.score > 3)`"));
                String::new()
            }
        };
        if KEYWORDS.contains(&name.as_str()) {
            let message = format!("`{name}` 是保留字，不能當參數名稱");
            self.report(Diag::new(ErrorCode::E009, binder.span, message));
        }
        let taken = self.locals.iter().any(|local| local.name == name)
            || self.names.lets.iter().chain(self.names.emits).any(|item| *item.name == *name);
        if taken {
            let message = format!("`{name}` 已經被外層使用");
            let diag = Diag::new(ErrorCode::E009, binder.span, message);
            self.report(diag.help("換一個參數名稱"));
        }
        let slot = self.locals.len();
        let param = Some(name.as_str().into());
        self.locals.push(Local { name, ty: elem.clone(), path });
        let body = self.check(body);
        self.locals.pop();
        Lambda { param, elem: elem.clone(), slot, body }
    }

    fn custom_aggregate(
        &mut self,
        ast: &Expr,
        receiver: Node,
        elem: &Ty,
        path: String,
        name: &Name,
        args: &[Expr],
    ) -> Node {
        let env = self.env;
        let Some(entry) = env.registry.get(&name.text) else { return Self::failed(ast) };
        let Callable::Aggregate(aggregate) = &entry.callable else { return Self::failed(ast) };
        // 參數個數不會同時符合兩種形式，登記時已檢查
        let has_extra = |extra| entry.overloads.iter().any(|o| o.params.len() == extra + 1);
        let is_lambda = args.len() >= 2 && has_extra(args.len() - 2);
        if !is_lambda && !has_extra(args.len()) {
            if elem.is_unknown() {
                return Self::failed(ast);
            }
            let message = format!("`{}` 的參數個數不對", name.text);
            let diag = Diag::new(ErrorCode::E007, name.span, message);
            let help = format!("例如 `xs.{0}(...)` 或 `xs.{0}(x, 值, ...)`", name.text);
            return self.fail(ast, diag.help(help));
        }

        let slot = self.locals.len();
        let (param, item, extra) = if is_lambda {
            let lambda = self.lambda(elem, path, args);
            (lambda.param, lambda.body, &args[2..])
        } else {
            let item =
                Node { id: ast.id, span: name.span, ty: elem.clone(), kind: Kind::Local(slot) };
            (None, item, args)
        };
        let mut nodes = vec![item];
        nodes.extend(extra.iter().map(|arg| self.check(arg)));
        if nodes.iter().any(|node| node.ty.is_unknown()) {
            return Self::failed(ast);
        }
        let Some(overload) = resolve_overload(&entry.overloads, &nodes) else {
            return self.fail(ast, no_overload(name, &entry.overloads, &nodes));
        };
        let mut nodes = apply_overload(overload, nodes);
        let body = nodes.remove(0);
        // 直接形式且不需轉型時，元素本身就是值
        let lambda = (!matches!(body.kind, Kind::Local(s) if s == slot && !is_lambda))
            .then_some(Lambda { param, elem: elem.clone(), slot, body });
        let op =
            CollectOp::Custom { aggregate: Opaque(aggregate.clone()), ret: overload.ret.clone() };
        self.collect(ast, Ty::from(&overload.ret), op, receiver, lambda, nodes)
    }
}
