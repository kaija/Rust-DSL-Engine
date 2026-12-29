//! 單一運算式的型別檢查。

use std::{collections::BTreeSet, sync::Arc};

use super::{
    infer::Fields,
    ir::{Conversion, Kind, Node, Opaque, Ty},
};
use crate::{
    env::Env,
    error::{Diag, ErrorCode},
    functions::{
        FunctionError, Overload,
        registry::{COLLECTION_METHODS, Callable, SPECIAL_FORMS},
    },
    schema::suggest,
    syntax::{
        ast::{BinaryOp, Expr, ExprKind, Name},
        span::Span,
    },
    value::{Value, field_default},
};

/// 運算式所在的段落，決定可以使用哪些名稱。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Scope {
    GroupBy,
    Let,
    When,
    Emit,
    Evidence,
}

/// `let` 或 `emit` 的一個項目，供其他運算式引用。
#[derive(Clone, Debug)]
pub(crate) struct Named {
    pub(crate) name: Arc<str>,
    /// 檢查結果；還沒檢查到時為 `None`
    pub(crate) node: Option<Node>,
    /// 用來描述缺欄位的位置，見 [`Local::path`]
    pub(crate) path: String,
}

impl Named {
    pub(crate) fn new(name: &Arc<str>) -> Self {
        Self { name: name.clone(), node: None, path: String::new() }
    }
}

/// 運算式可以引用的規則內名稱。
#[derive(Clone, Copy)]
pub(crate) struct Names<'c> {
    pub(crate) lets: &'c [Named],
    pub(crate) emits: &'c [Named],
}

pub(super) struct Local {
    pub(super) name: String,
    pub(super) ty: Ty,
    /// 用來描述缺欄位的位置，例如 `items[]`
    pub(super) path: String,
}

pub(crate) struct Checker<'c> {
    pub(super) env: &'c Env,
    root: Arc<str>,
    scope: Scope,
    pub(super) names: Names<'c>,
    fields: Fields<'c>,
    pub(super) locals: Vec<Local>,
    pub(crate) diags: Vec<Diag>,
    /// 這個型別缺少、讀成預設值的欄位
    pub(crate) missing: BTreeSet<String>,
}

impl<'c> Checker<'c> {
    pub(crate) fn new(
        env: &'c Env,
        root: Arc<str>,
        scope: Scope,
        names: Names<'c>,
        fields: Fields<'c>,
    ) -> Self {
        Self {
            env,
            root,
            scope,
            names,
            fields,
            locals: Vec::new(),
            diags: Vec::new(),
            missing: BTreeSet::new(),
        }
    }

    pub(super) fn report(&mut self, diag: Diag) {
        self.diags.push(diag);
    }

    pub(super) fn node(ast: &Expr, ty: Ty, kind: Kind) -> Node {
        Node { id: ast.id, span: ast.span, ty, kind }
    }

    /// 已回報錯誤的節點。
    pub(super) fn failed(ast: &Expr) -> Node {
        Self::node(ast, Ty::Unknown, Kind::Const(Value::Bool(false)))
    }

    /// 內層有還不知道型別的部分，但結果的型別已經確定。
    ///
    /// 沒寫 `message` 時，欄位的型別要靠其他 message type 得知。這裡若放棄型別，
    /// `records[last.x].y` 的 `y` 就會因為某個型別沒有 `x` 而找不到。
    pub(super) fn unresolved(&self, ast: &Expr, ty: Ty) -> Node {
        if ty.is_unknown() {
            return Self::failed(ast);
        }
        let default = ty.default_value(&self.env.schema);
        Self::node(ast, ty, Kind::Missing(default))
    }

    pub(super) fn fail(&mut self, ast: &Expr, diag: Diag) -> Node {
        self.report(diag);
        Self::failed(ast)
    }

    pub(crate) fn check(&mut self, ast: &Expr) -> Node {
        let node = self.check_kind(ast);
        self.fields.observe(ast.id, &node.ty);
        node
    }

    fn check_kind(&mut self, ast: &Expr) -> Node {
        let constant = |ty, value| Self::node(ast, ty, Kind::Const(value));
        match &ast.kind {
            ExprKind::Bool(v) => constant(Ty::Bool, Value::Bool(*v)),
            ExprKind::Int(v) => constant(Ty::Int, Value::Int(*v)),
            ExprKind::UInt(v) => constant(Ty::UInt, Value::UInt(*v)),
            ExprKind::Float(v) => constant(Ty::Float, Value::Float(*v)),
            ExprKind::Str(v) => constant(Ty::String, Value::Str(v.clone().into())),
            ExprKind::Duration(v) => constant(Ty::Duration, Value::Duration(*v)),
            ExprKind::Ident(name) => self.name(ast, name),
            ExprKind::List(items) => {
                let items = items.iter().map(|item| self.check(item)).collect();
                match self.unify(items, "list 的元素") {
                    Some((items, elem)) => Self::node(ast, Ty::list(elem), Kind::List(items)),
                    None => Self::failed(ast),
                }
            }
            ExprKind::Not(inner) => {
                let inner = self.check_bool(inner, "`!`");
                Self::node(ast, Ty::Bool, Kind::Not(inner.into()))
            }
            ExprKind::Negate(inner) => self.negate(ast, inner),
            ExprKind::And(items) => {
                let items = items.iter().map(|item| self.check_bool(item, "`&&`")).collect();
                Self::node(ast, Ty::Bool, Kind::And(items))
            }
            ExprKind::Or(items) => {
                let items = items.iter().map(|item| self.check_bool(item, "`||`")).collect();
                Self::node(ast, Ty::Bool, Kind::Or(items))
            }
            ExprKind::Binary(BinaryOp::In, left, right) => self.membership(ast, left, right),
            ExprKind::Binary(op, left, right) => {
                let (left, right) = (self.check(left), self.check(right));
                match op {
                    BinaryOp::Add
                    | BinaryOp::Sub
                    | BinaryOp::Mul
                    | BinaryOp::Div
                    | BinaryOp::Rem => self.arithmetic(ast, *op, left, right),
                    _ => self.comparison(ast, *op, left, right),
                }
            }
            ExprKind::Conditional(condition, yes, no) => {
                let condition = self.check_bool(condition, "`?` 的條件");
                let branches = vec![self.check(yes), self.check(no)];
                let Some((mut branches, ty)) = self.unify(branches, "`? :` 的兩個結果") else {
                    return Self::failed(ast);
                };
                let (no, yes) = (branches.pop(), branches.pop());
                let (Some(yes), Some(no)) = (yes, no) else { return Self::failed(ast) };
                Self::node(ast, ty, Kind::Conditional(condition.into(), yes.into(), no.into()))
            }
            ExprKind::Field(base, name) => self.field(ast, base, name),
            ExprKind::Index(base, index) => self.index(ast, base, index),
            ExprKind::Call(name, args) if name.text == "has" => self.has(ast, name, args),
            ExprKind::Call(name, args) => {
                if COLLECTION_METHODS.contains(&name.text.as_str()) {
                    let message = format!("`{}` 是集合的方法，不是函數", name.text);
                    let help = format!("寫成 `prev.{}(...)`", name.text);
                    let diag = Diag::new(ErrorCode::E006, name.span, message).help(help);
                    return self.fail(ast, diag);
                }
                let args = args.iter().map(|arg| self.check(arg)).collect();
                self.call(ast, name, args)
            }
            ExprKind::Method(receiver, name, args) => self.method(ast, receiver, name, args),
        }
    }

    // ---- 名稱與存取 ----

    fn name(&mut self, ast: &Expr, name: &str) -> Node {
        let record = Ty::Record(self.root.clone());
        if let Some(slot) = self.locals.iter().position(|local| local.name == name) {
            return Self::node(ast, self.locals[slot].ty.clone(), Kind::Local(slot));
        }
        let in_group_by = self.scope == Scope::GroupBy;
        let not_here = |help: &str| {
            Diag::new(ErrorCode::E014, ast.span, format!("這裡不可以使用 `{name}`")).help(help)
        };
        match name {
            "msg" if in_group_by => return Self::node(ast, record, Kind::Msg),
            "msg" => {
                let help =
                    "最後一筆請用 `last`；逐筆處理請用 lambda 參數，例如 `prev.count(p, p.x)`";
                return self.fail(ast, not_here(help));
            }
            "last" | "prev" | "records" if in_group_by => {
                return self.fail(ast, not_here("在 `group_by` 裡用 `msg` 代表每一筆"));
            }
            "last" => return Self::node(ast, record, Kind::Last),
            "prev" => return Self::node(ast, Ty::list(record), Kind::Prev),
            "records" => return Self::node(ast, Ty::list(record), Kind::Records),
            _ => {}
        }
        if let Some(index) = self.names.lets.iter().position(|item| &*item.name == name) {
            if in_group_by {
                return self.fail(ast, not_here("`group_by` 只能用 `msg`，不能用 `let` 的定義"));
            }
            // 沒有結果代表循環引用，已經回報過
            let Some(node) = &self.names.lets[index].node else { return Self::failed(ast) };
            return node
                .constant_at(ast.id, ast.span)
                .unwrap_or_else(|| Self::node(ast, node.ty.clone(), Kind::Let(index)));
        }
        if let Some(index) = self.names.emits.iter().position(|item| &*item.name == name) {
            if self.scope != Scope::Emit {
                let help = "`emit` 的名稱只能在其他 `emit` 項目裡使用；要共用的值請放在 `let`";
                return self.fail(ast, not_here(help));
            }
            let Some(node) = &self.names.emits[index].node else { return Self::failed(ast) };
            return Self::node(ast, node.ty.clone(), Kind::Emit(index));
        }

        let diag = Diag::new(ErrorCode::E002, ast.span, format!("沒有 `{name}` 這個名稱"));
        if self.env.registry.get(name).is_some() || SPECIAL_FORMS.contains(&name) {
            return self.fail(ast, diag.help(format!("呼叫函數要加括號：`{name}(...)`")));
        }
        let is_field = self.schema_has_root_field(name);
        let fixed: &[&str] = if in_group_by { &["msg"] } else { &["last", "prev", "records"] };
        let locals = self.locals.iter().map(|local| local.name.as_str());
        let lets = self.names.lets.iter().filter(|_| !in_group_by).map(|item| &*item.name);
        let in_emit = self.scope == Scope::Emit;
        let emits = self.names.emits.iter().filter(|_| in_emit).map(|item| &*item.name);
        let close = suggest(name, fixed.iter().copied().chain(locals).chain(lets).chain(emits));
        let diag = match close {
            None if is_field => {
                diag.help(format!("欄位要接在 record 後面，例如 `{}.{name}`", fixed[0]))
            }
            close => diag.suggest(close),
        };
        self.fail(ast, diag)
    }

    fn schema_has_root_field(&self, name: &str) -> bool {
        self.env.schema.message(&self.root).is_some_and(|def| def.field(name).is_some())
    }

    fn field(&mut self, ast: &Expr, base_ast: &Expr, name: &Name) -> Node {
        let base = self.check(base_ast);
        let (Ty::Message(message) | Ty::Record(message)) = &base.ty else {
            if base.ty.is_unknown() {
                return Self::failed(ast);
            }
            let message = format!("{} 沒有欄位可以讀取", base.ty);
            let diag = Diag::new(ErrorCode::E005, name.span, message);
            let diag = match &base.ty {
                Ty::List(_) => diag.help(format!(
                    "逐筆處理請用 lambda，例如 `{}.any(x, x.{} == ...)`",
                    self.describe(base_ast),
                    name.text
                )),
                Ty::Map(..) => diag.help(format!("map 用 key 取值：`[\"{}\"]`", name.text)),
                _ => diag,
            };
            return self.fail(ast, diag);
        };
        let Some(def) = self.env.schema.message(message) else { return Self::failed(ast) };
        if let Some(field) = def.field(&name.text) {
            let kind = Kind::Field {
                field: field.clone(),
                default: field_default(field, &self.env.schema),
                base: base.into(),
            };
            return Self::node(ast, Ty::from(&field.ty), kind);
        }

        let is_root = matches!(base.ty, Ty::Record(_));
        match self.fields.resolve(&self.env.schema, ast.id, def, is_root, name) {
            Ok(Some(ty)) => {
                self.missing.insert(self.path(ast));
                let default = ty.default_value(&self.env.schema);
                Self::node(ast, ty, Kind::Missing(default))
            }
            Ok(None) => Self::failed(ast),
            Err(diag) => self.fail(ast, diag),
        }
    }

    /// 欄位位置的文字表示，不含 `last` 或最外層 lambda 參數。
    pub(super) fn path(&self, ast: &Expr) -> String {
        match &ast.kind {
            ExprKind::Ident(name) => {
                let local = self.locals.iter().find(|local| local.name == *name);
                let named = self.names.lets.iter().find(|item| *item.name == **name);
                let path = local.map(|local| &local.path).or(named.map(|item| &item.path));
                path.cloned().unwrap_or_default()
            }
            ExprKind::Field(base, name) => match self.path(base).as_str() {
                "" => name.text.clone(),
                base => format!("{base}.{}", name.text),
            },
            ExprKind::Index(base, _) | ExprKind::Method(base, ..) => match self.path(base).as_str()
            {
                "" => String::new(),
                base => format!("{base}[]"),
            },
            _ => String::new(),
        }
    }

    /// 錯誤訊息裡指稱某個集合時使用的簡短文字。
    fn describe(&self, ast: &Expr) -> String {
        match &ast.kind {
            ExprKind::Ident(name) => name.clone(),
            ExprKind::Field(base, name) => format!("{}.{}", self.describe(base), name.text),
            _ => "xs".into(),
        }
    }

    fn index(&mut self, ast: &Expr, base: &Expr, index: &Expr) -> Node {
        let (base, index) = (self.check(base), self.check(index));
        match base.ty.clone() {
            Ty::Unknown => Self::failed(ast),
            Ty::List(elem) => {
                if *elem == Ty::Undetermined {
                    return self.fail(ast, undetermined(base.span));
                }
                if index.ty.is_unknown() || elem.is_unknown() {
                    return self.unresolved(ast, (*elem).clone());
                }
                if !matches!(index.ty, Ty::Int | Ty::UInt) {
                    let message = format!("list 的索引要是整數，這裡是 {}", index.ty);
                    return self.fail(ast, Diag::new(ErrorCode::E005, index.span, message));
                }
                if matches!(index.kind, Kind::Const(Value::Int(..0))) {
                    let diag = Diag::new(ErrorCode::E008, index.span, "索引不可以是負數");
                    return self.fail(ast, diag.help("最後一個元素請用 `.last()`"));
                }
                let default = elem.default_value(&self.env.schema);
                let kind = Kind::Index { base: base.into(), index: index.into(), default };
                Self::node(ast, (*elem).clone(), kind)
            }
            Ty::Map(key_ty, value_ty) => {
                let Some(key) = self.expect(index, &key_ty, "map 的 key") else {
                    return Self::failed(ast);
                };
                let default = value_ty.default_value(&self.env.schema);
                let kind = Kind::Entry { base: base.into(), key: key.into(), default };
                Self::node(ast, (*value_ty).clone(), kind)
            }
            other => {
                let diag =
                    Diag::new(ErrorCode::E005, base.span, format!("{other} 不可以用 `[ ]` 取值"));
                let diag = match other {
                    Ty::String => diag.help("取部分字串請用 `substring(s, start, len)`"),
                    _ => diag,
                };
                self.fail(ast, diag)
            }
        }
    }

    fn has(&mut self, ast: &Expr, name: &Name, args: &[Expr]) -> Node {
        let [arg] = args else {
            let diag = Diag::new(ErrorCode::E007, name.span, "`has` 需要一個參數");
            return self.fail(ast, diag.help("例如 `has(last.score)`"));
        };
        let node = self.check(arg);
        if node.ty.is_unknown() {
            return Self::failed(ast);
        }
        if !matches!(arg.kind, ExprKind::Field(..) | ExprKind::Index(..)) {
            let message = "`has` 的參數必須是欄位、`list[i]` 或 `map[key]`";
            let diag = Diag::new(ErrorCode::E007, arg.span, message);
            return self.fail(ast, diag.help("例如 `has(last.score)`"));
        }
        Self::node(ast, Ty::Bool, Kind::Has(node.into()))
    }

    // ---- 運算子 ----

    fn check_bool(&mut self, ast: &Expr, place: &str) -> Node {
        let node = self.check(ast);
        if node.ty != Ty::Bool && !node.ty.is_unknown() {
            let message = format!("{place} 需要 bool，這裡是 {}", node.ty);
            let diag = Diag::new(ErrorCode::E005, ast.span, message);
            self.report(match &ast.kind {
                ExprKind::Field(..) | ExprKind::Index(..) => {
                    diag.help("要判斷有沒有值請用 `has(...)`")
                }
                _ => diag,
            });
        }
        node
    }

    fn negate(&mut self, ast: &Expr, inner: &Expr) -> Node {
        let inner = self.check(inner);
        let ty = match inner.ty {
            Ty::Unknown => return Self::failed(ast),
            Ty::Int | Ty::UInt => Ty::Int,
            Ty::Float => Ty::Float,
            Ty::Duration => Ty::Duration,
            _ => {
                let message = format!("{} 不可以加負號", inner.ty);
                return self.fail(ast, Diag::new(ErrorCode::E005, ast.span, message));
            }
        };
        Self::node(ast, ty, Kind::Negate(inner.into()))
    }

    fn arithmetic(&mut self, ast: &Expr, op: BinaryOp, left: Node, right: Node) -> Node {
        if left.ty.is_unknown() || right.ty.is_unknown() {
            return Self::failed(ast);
        }
        let binary = |ty, left: Node, right: Node| {
            Self::node(ast, ty, Kind::Binary(op, left.into(), right.into()))
        };
        let numeric = left.ty.is_numeric() && right.ty.is_numeric();
        let (left, right) = if numeric { match_literals(left, right) } else { (left, right) };
        if numeric {
            if op == BinaryOp::Div {
                return binary(Ty::Float, to_float(left), to_float(right));
            }
            if left.ty == right.ty && left.ty != Ty::Float {
                let ty = match (op, &left.ty) {
                    (BinaryOp::Sub, _) => Ty::Int,
                    (_, ty) => ty.clone(),
                };
                return binary(ty, left, right);
            }
            if op != BinaryOp::Rem {
                return binary(Ty::Float, to_float(left), to_float(right));
            }
        }
        let ty = match (op, &left.ty, &right.ty) {
            (BinaryOp::Add, Ty::String, Ty::String) => Some(Ty::String),
            (BinaryOp::Add | BinaryOp::Sub, Ty::Timestamp, Ty::Duration) => Some(Ty::Timestamp),
            (BinaryOp::Sub, Ty::Timestamp, Ty::Timestamp) => Some(Ty::Duration),
            (BinaryOp::Add | BinaryOp::Sub, Ty::Duration, Ty::Duration) => Some(Ty::Duration),
            _ => None,
        };
        if let Some(ty) = ty {
            return binary(ty, left, right);
        }
        let message = format!("`{}` 不能用在 {} 與 {}", op.symbol(), left.ty, right.ty);
        let diag = Diag::new(ErrorCode::E005, ast.span, message);
        let diag = match (op, &left.ty, &right.ty) {
            (BinaryOp::Rem, a, b) if a.is_numeric() && b.is_numeric() => {
                diag.help("`%` 只接受相同型別的整數，可以先用 `int(...)` 轉換")
            }
            (BinaryOp::Add, Ty::Duration, Ty::Timestamp) => diag.help("把時間點寫在左邊"),
            (BinaryOp::Add, Ty::String, _) | (BinaryOp::Add, _, Ty::String) => {
                diag.help("先用 `string(...)` 轉成字串")
            }
            (_, Ty::Timestamp, b) if b.is_numeric() => diag.help("時長要帶單位，例如 `30m`、`7d`"),
            _ => diag,
        };
        self.fail(ast, diag)
    }

    fn comparison(&mut self, ast: &Expr, op: BinaryOp, left: Node, right: Node) -> Node {
        let left_ty = left.ty.clone();
        let left = self.enum_literal(left, &right.ty);
        let right = self.enum_literal(right, &left_ty);
        let (Some(left), Some(right)) = (left, right) else { return Self::failed(ast) };
        if !left.ty.is_unknown() && !right.ty.is_unknown() {
            let same = left.ty == right.ty || (left.ty.is_numeric() && right.ty.is_numeric());
            let allowed = match op {
                BinaryOp::Eq | BinaryOp::Ne => left.ty.is_scalar(),
                _ => left.ty.is_ordered(),
            };
            if !same || !allowed {
                let diag = incomparable(op, &left, &right, ast.span);
                return self.fail(ast, diag);
            }
        }
        Self::node(ast, Ty::Bool, Kind::Binary(op, left.into(), right.into()))
    }

    /// 與 enum 比較的字串常數換成編號；名稱不存在時回報錯誤並回傳 `None`。
    fn enum_literal(&mut self, node: Node, other: &Ty) -> Option<Node> {
        let (Ty::Enum(name), Kind::Const(Value::Str(text))) = (other, &node.kind) else {
            return Some(node);
        };
        let def = self.env.schema.enumeration(name)?;
        if let Some(number) = def.number(text) {
            return Some(Node {
                ty: other.clone(),
                kind: Kind::Const(Value::Enum(number)),
                ..node
            });
        }
        let message = format!("enum {name} 沒有成員 \"{text}\"");
        let close = suggest(text, def.names());
        let diag = Diag::new(ErrorCode::E005, node.span, message);
        let diag = match close {
            Some(_) => diag.suggest(close),
            None => {
                let names: Vec<_> = def.names().take(8).collect();
                diag.help(format!("可用的成員：{}", names.join("、")))
            }
        };
        self.report(diag);
        None
    }

    fn membership(&mut self, ast: &Expr, left: &Expr, right: &Expr) -> Node {
        let mut left = self.check(left);
        // list 常數逐一轉換，enum 名稱打錯時才能指到正確的元素
        let mut right = match &right.kind {
            ExprKind::List(items) => {
                let items = items.iter().map(|item| self.check(item)).collect();
                Self::node(right, Ty::list(Ty::Undetermined), Kind::List(items))
            }
            _ => self.check(right),
        };
        if let Kind::List(items) = right.kind {
            let items: Option<Vec<_>> =
                items.into_iter().map(|item| self.enum_literal(item, &left.ty)).collect();
            let Some((items, elem)) = items.and_then(|items| self.unify(items, "list 的元素"))
            else {
                return Self::failed(ast);
            };
            right = Node { ty: Ty::list(elem), kind: Kind::List(items), ..right }.fold();
        }
        if left.ty.is_unknown() || right.ty.is_unknown() {
            return Self::node(ast, Ty::Bool, Kind::Const(Value::Bool(false)));
        }
        let elem = match &right.ty {
            Ty::List(elem) => elem.clone(),
            Ty::Map(key, _) => key.clone(),
            other => {
                let message = format!("`in` 的右邊要是 list 或 map，這裡是 {other}");
                let diag = Diag::new(ErrorCode::E005, right.span, message);
                return self.fail(
                    ast,
                    match other {
                        Ty::String => diag.help("找子字串請用 `contains(s, sub)`"),
                        _ => diag,
                    },
                );
            }
        };
        left = match self.enum_literal(left, &elem) {
            Some(left) => left,
            None => return Self::failed(ast),
        };
        let is_map = matches!(right.ty, Ty::Map(..));
        if is_map {
            let Some(key) = self.expect(left, &elem, "map 的 key") else {
                return Self::failed(ast);
            };
            left = key;
        } else {
            let same = left.ty == *elem || (left.ty.is_numeric() && elem.is_numeric());
            if *elem != Ty::Undetermined && !(same && left.ty.is_scalar()) {
                let sample = Node { ty: (*elem).clone(), ..right };
                return self.fail(ast, incomparable(BinaryOp::In, &left, &sample, ast.span));
            }
        }
        Self::node(ast, Ty::Bool, Kind::Binary(BinaryOp::In, left.into(), right.into()))
    }

    // ---- 型別轉換 ----

    /// 轉成 `target`；做不到時回報錯誤並回傳 `None`。
    pub(super) fn expect(&mut self, node: Node, target: &Ty, place: &str) -> Option<Node> {
        if node.ty.is_unknown() || target.is_unknown() {
            return None;
        }
        if can_coerce(&node, target) {
            return Some(coerce(node, target));
        }
        let message = format!("{place} 需要 {target}，這裡是 {}", node.ty);
        self.report(Diag::new(ErrorCode::E005, node.span, message));
        None
    }

    /// 把多個節點轉成同一個型別。
    fn unify(&mut self, nodes: Vec<Node>, place: &str) -> Option<(Vec<Node>, Ty)> {
        if nodes.iter().any(|node| node.ty.is_unknown()) {
            return None;
        }
        let target = common_type(&nodes);
        if let Some(odd) = nodes.iter().find(|node| !can_coerce(node, &target)) {
            let message = format!("{place} 型別要一致，這裡有 {target} 與 {}", odd.ty);
            self.report(Diag::new(ErrorCode::E005, odd.span, message));
            return None;
        }
        Some((nodes.into_iter().map(|node| coerce(node, &target)).collect(), target))
    }

    // ---- 呼叫 ----

    fn method(&mut self, ast: &Expr, receiver: &Expr, name: &Name, args: &[Expr]) -> Node {
        let node = self.check(receiver);
        let text = name.text.as_str();
        let aggregate = self
            .env
            .registry
            .get(text)
            .is_some_and(|entry| matches!(entry.callable, Callable::Aggregate(_)));
        if COLLECTION_METHODS.contains(&text) || aggregate {
            return match node.ty.clone() {
                // 參數裡的欄位仍然要檢查
                Ty::Unknown => self.collection(ast, node, &Ty::Unknown, String::new(), name, args),
                Ty::List(elem) if *elem == Ty::Undetermined => {
                    self.fail(ast, undetermined(node.span))
                }
                Ty::List(elem) => {
                    let path = match self.path(receiver).as_str() {
                        "" => String::new(),
                        path => format!("{path}[]"),
                    };
                    self.collection(ast, node, &elem, path, name, args)
                }
                other => {
                    let message = format!("`{text}` 只能用在 list，這裡是 {other}");
                    self.fail(ast, Diag::new(ErrorCode::E005, name.span, message))
                }
            };
        }
        if text == "has" {
            let diag = Diag::new(ErrorCode::E006, name.span, "`has` 不是方法");
            return self.fail(ast, diag.help("寫成 `has(last.score)`"));
        }
        let mut nodes = vec![node];
        nodes.extend(args.iter().map(|arg| self.check(arg)));
        self.call(ast, name, nodes)
    }

    /// 一般函數呼叫，`x.f(y)` 與 `f(x, y)` 都會到這裡。
    fn call(&mut self, ast: &Expr, name: &Name, args: Vec<Node>) -> Node {
        let text = name.text.as_str();
        if SPECIAL_FORMS.contains(&text) {
            return self.special_form(ast, name, args);
        }
        let env = self.env;
        let Some(entry) = env.registry.get(text) else {
            let diag = Diag::new(ErrorCode::E006, name.span, format!("沒有函數 `{text}`"));
            let known = env.registry.names().chain(COLLECTION_METHODS).chain(SPECIAL_FORMS);
            return self.fail(ast, diag.suggest(suggest(text, known)));
        };
        let Callable::Function(function) = &entry.callable else {
            let message = format!("`{text}` 是集合的方法，不是函數");
            let diag = Diag::new(ErrorCode::E006, name.span, message);
            return self.fail(ast, diag.help(format!("寫成 `prev.{text}(...)`")));
        };
        if args.iter().any(|arg| arg.ty.is_unknown()) {
            return Self::failed(ast);
        }
        let Some(overload) = resolve_overload(&entry.overloads, &args) else {
            return self.fail(ast, no_overload(name, &entry.overloads, &args));
        };
        let args = apply_overload(overload, args);
        let consts: Vec<_> = args.iter().map(Node::constant).collect();
        let function = match function.specialize(&consts) {
            Ok(specialized) => specialized.unwrap_or_else(|| function.clone()),
            Err(error) => {
                let argument = match &error {
                    FunctionError::Argument { index, .. } => args.get(*index),
                    _ => None,
                };
                let span = argument.map_or(ast.span, |arg| arg.span);
                let message = format!("`{text}` 的參數無效：{error}");
                return self.fail(ast, Diag::new(ErrorCode::E008, span, message));
            }
        };
        let kind = Kind::Call { function: Opaque(function), args, ret: overload.ret.clone() };
        Self::node(ast, Ty::from(&overload.ret), kind)
    }

    fn special_form(&mut self, ast: &Expr, name: &Name, args: Vec<Node>) -> Node {
        let text = name.text.as_str();
        let Ok([arg]) = <[Node; 1]>::try_from(args) else {
            let message = format!("`{text}` 需要一個參數");
            return self.fail(ast, Diag::new(ErrorCode::E007, name.span, message));
        };
        if arg.ty.is_unknown() {
            return Self::failed(ast);
        }
        let (conversion, ty, accepted) = match text {
            "length" => {
                let accepted = matches!(arg.ty, Ty::String | Ty::Bytes | Ty::List(_) | Ty::Map(..));
                if accepted {
                    return Self::node(ast, Ty::Int, Kind::Length(arg.into()));
                }
                (None, Ty::Int, false)
            }
            "int" => {
                let accepted =
                    arg.ty.is_numeric() || matches!(arg.ty, Ty::String | Ty::Enum(_) | Ty::Bool);
                (Some(Conversion::Int), Ty::Int, accepted)
            }
            "float" => {
                let accepted = arg.ty.is_numeric() || arg.ty == Ty::String;
                (Some(Conversion::Float), Ty::Float, accepted)
            }
            "string" => (Some(Conversion::String), Ty::String, arg.ty.is_scalar()),
            _ => {
                let accepted = matches!(arg.ty, Ty::Bool | Ty::String);
                (Some(Conversion::Bool), Ty::Bool, accepted)
            }
        };
        let (Some(conversion), true) = (conversion, accepted) else {
            let message = format!("`{text}` 不接受 {}", arg.ty);
            return self.fail(ast, Diag::new(ErrorCode::E007, arg.span, message));
        };
        let kind = match (conversion, arg.ty.enumeration(&self.env.schema)) {
            (Conversion::String, Some(def)) => Kind::EnumName(def.clone(), arg.into()),
            _ => Kind::Convert(conversion, arg.into()),
        };
        Self::node(ast, ty, kind)
    }
}

fn undetermined(span: Span) -> Diag {
    Diag::new(ErrorCode::E005, span, "無法判斷空 list 的元素型別")
}

fn incomparable(op: BinaryOp, left: &Node, right: &Node, span: Span) -> Diag {
    let message = format!("`{}` 不能用在 {} 與 {}", op.symbol(), left.ty, right.ty);
    let diag = Diag::new(ErrorCode::E005, span, message);
    match (&left.ty, &right.ty) {
        (Ty::Enum(_), other) | (other, Ty::Enum(_)) if other.is_numeric() => {
            diag.help("要比較編號請用 `int(...)` 轉換 enum")
        }
        (Ty::Enum(_), Ty::String) | (Ty::String, Ty::Enum(_)) => {
            diag.help("enum 只能直接跟字串常數比較；其他字串請先用 `string(...)` 轉換 enum")
        }
        (Ty::Enum(_), Ty::Enum(_)) => diag.help("要比較編號請用 `int(...)` 轉換 enum"),
        (Ty::Timestamp, Ty::String) | (Ty::String, Ty::Timestamp) => {
            diag.help("時間點寫成 `timestamp(\"2026-01-02T03:04:05Z\")`")
        }
        (Ty::Duration, other) | (other, Ty::Duration) if other.is_numeric() => {
            diag.help("時長要帶單位，例如 `30m`、`7d`")
        }
        (Ty::List(_), other) if other.is_numeric() => diag.help("要比較個數請用 `.count()`"),
        (Ty::Message(_) | Ty::Record(_), _) => diag.help("請比較 message 裡的欄位"),
        _ => diag,
    }
}

/// 整數常數依對面的型別調整。
fn match_literals(left: Node, right: Node) -> (Node, Node) {
    let adapt = |node: Node, other: &Ty| {
        if *other == Ty::UInt && can_coerce(&node, other) { coerce(node, other) } else { node }
    };
    let left = adapt(left, &right.ty);
    let right = adapt(right, &left.ty);
    (left, right)
}

fn to_float(node: Node) -> Node {
    coerce(node, &Ty::Float)
}

/// 能否自動轉成 `target`：整數常數配合對面、整數轉浮點、空 list、record 當一般 message。
fn can_coerce(node: &Node, target: &Ty) -> bool {
    if node.ty == *target {
        return true;
    }
    match (&node.ty, target) {
        (Ty::Int, Ty::UInt) => matches!(node.kind, Kind::Const(Value::Int(0..))),
        (Ty::Int | Ty::UInt, Ty::Float) => true,
        (Ty::Record(from), Ty::Message(to)) => from == to,
        (Ty::List(elem), Ty::List(target)) => match &node.kind {
            _ if **elem == Ty::Undetermined => true,
            Kind::List(items) => items.iter().all(|item| can_coerce(item, target)),
            _ => matches!((&**elem, &**target), (Ty::Record(a), Ty::Message(b)) if a == b),
        },
        _ => false,
    }
}

/// 呼叫前必須先確認 [`can_coerce`]。
fn coerce(node: Node, target: &Ty) -> Node {
    if node.ty == *target {
        return node;
    }
    let ty = target.clone();
    let kind = match (node.kind, target) {
        (Kind::Const(Value::Int(v)), Ty::UInt) => Kind::Const(Value::UInt(v.unsigned_abs())),
        (Kind::Const(Value::Int(v)), Ty::Float) => Kind::Const(Value::Float(v as f64)),
        (Kind::Const(Value::UInt(v)), Ty::Float) => Kind::Const(Value::Float(v as f64)),
        (Kind::List(items), Ty::List(elem)) => {
            Kind::List(items.into_iter().map(|item| coerce(item, elem)).collect())
        }
        (kind, Ty::Float) => {
            Kind::ToFloat(Node { id: node.id, span: node.span, ty: node.ty, kind }.into())
        }
        (kind, _) => kind,
    };
    Node { id: node.id, span: node.span, ty, kind }
}

/// 一組節點的共同型別；不一致時回傳其中一種，由呼叫端找出不符的節點。
fn common_type(nodes: &[Node]) -> Ty {
    let is_literal = |node: &&Node| matches!(node.kind, Kind::Const(_));
    if nodes.iter().all(|node| node.ty.is_numeric()) && !nodes.is_empty() {
        let firm: Vec<&Ty> = nodes.iter().filter(|n| !is_literal(n)).map(|n| &n.ty).collect();
        let candidates = if firm.is_empty() { vec![&Ty::Int, &Ty::UInt] } else { firm };
        let fits = |ty: &&&Ty| nodes.iter().all(|node| can_coerce(node, ty));
        return candidates.iter().find(fits).map_or(Ty::Float, |ty| (**ty).clone());
    }
    // 一般 message 比 record 寬鬆，非空 list 比空 list 明確
    let prefer = |ty: &Ty| match ty {
        Ty::Record(_) => 1,
        Ty::List(elem) if **elem == Ty::Undetermined => 2,
        Ty::List(elem) if matches!(**elem, Ty::Record(_)) => 1,
        _ => 0,
    };
    nodes
        .iter()
        .map(|node| &node.ty)
        .min_by_key(|ty| prefer(ty))
        .cloned()
        .unwrap_or(Ty::Undetermined)
}

/// 先找型別完全相同的，再找轉型後相符的。
pub(super) fn resolve_overload<'o>(
    overloads: &'o [Overload],
    args: &[Node],
) -> Option<&'o Overload> {
    let matching = |accept: fn(&Node, &Ty) -> bool| {
        overloads.iter().find(|overload| {
            overload.accepts_count(args.len())
                && args.iter().enumerate().all(|(index, arg)| {
                    overload.param(index).is_some_and(|param| accept(arg, &Ty::from(param)))
                })
        })
    };
    matching(|arg, param| arg.ty == *param).or_else(|| matching(can_coerce))
}

pub(super) fn apply_overload(overload: &Overload, args: Vec<Node>) -> Vec<Node> {
    args.into_iter()
        .enumerate()
        .map(|(index, arg)| match overload.param(index) {
            Some(param) => coerce(arg, &Ty::from(param)).fold(),
            None => arg,
        })
        .collect()
}

pub(super) fn no_overload(name: &Name, overloads: &[Overload], args: &[Node]) -> Diag {
    let found: Vec<_> = args.iter().map(|arg| arg.ty.to_string()).collect();
    let message = format!("`{}` 不接受參數 ({})", name.text, found.join(", "));
    let usable: Vec<_> = overloads
        .iter()
        .map(|overload| {
            let mut params: Vec<_> = overload.params.iter().map(ToString::to_string).collect();
            params.extend(overload.rest.as_ref().map(|rest| format!("{rest}...")));
            format!("`{}({})`", name.text, params.join(", "))
        })
        .collect();
    Diag::new(ErrorCode::E007, name.span, message)
        .help(format!("可用的形式：{}", usable.join("、")))
}
