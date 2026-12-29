//! 規則層級的檢查：各段落、`let` 與 `emit` 的相依順序，以及適用的 message type。

use std::{
    cell::RefCell,
    collections::{BTreeSet, HashSet},
    sync::Arc,
};

use super::{
    expr::{Checker, Named, Names, Scope},
    infer::{Fields, Observed},
    ir::{Node, Ty},
};
use crate::{
    env::Env,
    error::{CompileError, CompileErrors, Diag, ErrorCode, Section},
    rule::Rule,
    schema::{EnumDef, suggest},
    syntax::{
        ast::{Ast, Expr, ExprKind},
        is_free_identifier,
        parser::parse,
        span::Span,
    },
};

/// 一條規則對一個 message type 的編譯結果。
#[derive(Clone, Debug)]
pub(crate) struct CompiledRule {
    pub(crate) id: Arc<str>,
    pub(crate) tags: Arc<[String]>,
    pub(crate) message: Arc<str>,
    pub(crate) group_by: Vec<CompiledExpr>,
    /// 依相依順序排列，用到時才求值
    pub(crate) lets: Vec<(Arc<str>, CompiledExpr)>,
    pub(crate) when: CompiledExpr,
    /// 依相依順序排列
    pub(crate) emit: Vec<(Arc<str>, CompiledExpr)>,
    pub(crate) evidence: Option<CompiledExpr>,
    /// 這個型別缺少、讀成預設值的欄位
    pub(crate) missing: Vec<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct CompiledExpr {
    pub(crate) source: Arc<str>,
    pub(crate) root: Node,
    /// 結果（或 list 元素）是 enum 時，輸出名稱用
    pub(crate) enumeration: Option<Arc<EnumDef>>,
}

/// 編譯整份規則，一次回報全部錯誤。
pub(crate) fn compile_rules(env: &Env, rules: &[Rule]) -> Result<Vec<CompiledRule>, CompileErrors> {
    let mut compiled = Vec::new();
    let mut errors = Vec::new();
    let mut ids = HashSet::new();
    for rule in rules {
        let mut report = |section, message: &str| {
            let diag = Diag::new(ErrorCode::E012, Span::default(), message);
            errors.push(CompileError::new(&rule.id, section, "", diag));
        };
        if rule.id.trim().is_empty() {
            report(Section::Rule, "規則 id 不可以空白");
        } else if !ids.insert(rule.id.as_str()) {
            report(Section::Rule, "規則 id 重複");
        }
        match compile_rule(env, rule) {
            Ok(rules) => compiled.extend(rules),
            Err(more) => errors.extend(more),
        }
    }
    if errors.is_empty() { Ok(compiled) } else { Err(CompileErrors::new(errors)) }
}

/// 一段運算式的原始碼與 AST；語法錯誤時沒有 AST。
struct Part {
    section: Section,
    scope: Scope,
    source: Arc<str>,
    ast: Option<Ast>,
}

/// 解析完成、還沒對應到 message type 的規則。
struct ParsedRule<'r> {
    rule: &'r Rule,
    /// 依 `group_by`、`let`、`when`、`emit`、`evidence` 排列；`let` 與 `emit` 依相依順序
    parts: Vec<Part>,
    let_names: Vec<Arc<str>>,
    emit_names: Vec<Arc<str>>,
}

/// 哪一段的錯誤。
type Located = (usize, Diag);

fn compile_rule(env: &Env, rule: &Rule) -> Result<Vec<CompiledRule>, Vec<CompileError>> {
    let mut errors = Vec::new();
    let types = message_types(env, rule, &mut errors);
    let parsed = parse_rule(env, rule, &mut errors);

    let explicit = !rule.message.0.is_empty();
    let observed: Vec<_> = parsed
        .parts
        .iter()
        .map(|part| RefCell::new(Observed::new(part.ast.as_ref().map_or(0, |ast| ast.node_count))))
        .collect();
    if !explicit {
        for ty in &types {
            // 這一輪只記錄型別，錯誤由第二輪回報
            let _ = check_type(env, &parsed, ty, |part| Fields::Observe(&observed[part]));
        }
    }

    let mut compiled = Vec::new();
    let mut found: Vec<(Located, Vec<&Arc<str>>)> = Vec::new();
    for ty in &types {
        let fields = |part: usize| {
            if explicit { Fields::Strict } else { Fields::Resolve(&observed[part]) }
        };
        match check_type(env, &parsed, ty, fields) {
            Ok(rule) => compiled.push(rule),
            Err(diags) => {
                for diag in diags {
                    match found.iter_mut().find(|(known, _)| *known == diag) {
                        Some((_, affected)) => affected.push(ty),
                        None => found.push((diag, vec![ty])),
                    }
                }
            }
        }
    }
    for ((part, mut diag), affected) in found {
        if affected.len() < types.len() {
            name_affected_types(&mut diag, &affected, explicit);
        }
        let part = &parsed.parts[part];
        errors.push(CompileError::new(&rule.id, part.section.clone(), &part.source, diag));
    }
    if errors.is_empty() { Ok(compiled) } else { Err(errors) }
}

/// 只有部分型別出錯時，指出是哪些型別。
fn name_affected_types(diag: &mut Diag, affected: &[&Arc<str>], explicit: bool) {
    let names: Vec<_> = affected.iter().map(|name| &***name).collect();
    if !names.iter().any(|name| diag.message.contains(name)) {
        diag.message = format!("{}（發生在 {}）", diag.message, names.join("、"));
    }
    if !explicit && diag.code != ErrorCode::E004 {
        let advice = "沒寫 `message` 的規則會套用到所有型別，只適用部分型別時請寫明 `message`";
        diag.help = Some(match diag.help.take() {
            Some(help) => format!("{help}；{advice}"),
            None => advice.into(),
        });
    }
}

fn message_types(env: &Env, rule: &Rule, errors: &mut Vec<CompileError>) -> Vec<Arc<str>> {
    if rule.message.0.is_empty() {
        return env.schema.roots().map(Into::into).collect();
    }
    let mut types: Vec<Arc<str>> = Vec::new();
    for name in &rule.message.0 {
        if !env.schema.roots().any(|root| root == name) {
            let message = format!("`{name}` 不是已登記的 message type");
            let diag = Diag::new(ErrorCode::E011, Span::default(), message)
                .suggest(suggest(name, env.schema.roots()));
            errors.push(CompileError::new(&rule.id, Section::Message, "", diag));
        } else if !types.iter().any(|known| **known == **name) {
            types.push(name.as_str().into());
        }
    }
    types
}

fn parse_rule<'r>(env: &Env, rule: &'r Rule, errors: &mut Vec<CompileError>) -> ParsedRule<'r> {
    let mut part = |section: Section, scope, source: &str| {
        let ast = match parse(source, env.limits.max_source_len, env.limits.max_depth) {
            Ok(ast) => Some(ast),
            Err(diag) => {
                errors.push(CompileError::new(&rule.id, section.clone(), source, diag));
                None
            }
        };
        Part { section, scope, source: source.into(), ast }
    };
    let mut parts: Vec<Part> = Vec::new();
    for (index, source) in rule.group_by.0.iter().enumerate() {
        parts.push(part(Section::GroupBy(index), Scope::GroupBy, source));
    }
    let lets = rule.definitions.iter();
    let lets = lets.map(|(name, source)| part(Section::Let(name.clone()), Scope::Let, source));
    let lets = Group::new(rule.definitions.keys(), lets.collect());
    let when = part(Section::When, Scope::When, &rule.when);
    let emits = rule.emit.iter();
    let emits = emits.map(|(name, source)| part(Section::Emit(name.clone()), Scope::Emit, source));
    let emits = Group::new(rule.emit.keys(), emits.collect());
    let evidence =
        rule.evidence.as_ref().map(|source| part(Section::Evidence, Scope::Evidence, source));

    let mut report = |part: &Part, diag| {
        errors.push(CompileError::new(&rule.id, part.section.clone(), &part.source, diag));
    };
    lets.check_names("let", &mut report);
    emits.check_names("emit", &mut report);
    for (name, part) in emits.names.iter().zip(&emits.parts) {
        // `fails: fails` 只是輸出同一個值；其他寫法會讓同一個名稱有兩種意思
        let is_same_value = part
            .ast
            .as_ref()
            .is_none_or(|ast| matches!(&ast.root.kind, ExprKind::Ident(text) if **text == **name));
        if lets.names.contains(name) && !is_same_value {
            let message = format!("`{name}` 同時是 `let` 與 `emit` 的名稱，但值不同");
            let help = format!("換一個名稱；要直接輸出 `let` 的值請寫 `{name}: {name}`");
            report(part, Diag::new(ErrorCode::E009, Span::default(), message).help(help));
        }
    }
    let emits = emits.sorted("emit", &lets.names, &mut report);
    let lets = lets.sorted("let", &[], &mut report);

    let let_names = lets.names;
    parts.extend(lets.parts);
    parts.push(when);
    parts.extend(emits.parts);
    parts.extend(evidence);
    check_depth(&parts, &let_names, env.limits.max_depth, &mut report);
    ParsedRule { rule, parts, let_names, emit_names: emits.names }
}

type Report<'r> = &'r mut dyn FnMut(&Part, Diag);

/// `let` 或 `emit` 的全部項目。
struct Group {
    names: Vec<Arc<str>>,
    parts: Vec<Part>,
}

impl Group {
    fn new<'n>(names: impl Iterator<Item = &'n String>, parts: Vec<Part>) -> Self {
        Self { names: names.map(|name| name.as_str().into()).collect(), parts }
    }

    fn check_names(&self, label: &str, report: Report<'_>) {
        for (name, part) in self.names.iter().zip(&self.parts) {
            if !is_free_identifier(name) {
                let message = format!("`{name}` 不能當 {label} 的名稱");
                let diag = Diag::new(ErrorCode::E009, Span::default(), message)
                    .help("名稱要是英文字母、數字與底線，而且不是保留字");
                report(part, diag);
            }
        }
    }

    /// 被引用的排在前面。`hidden` 是同名時優先的外層名稱，不算引用。
    fn sorted(self, label: &str, hidden: &[Arc<str>], report: Report<'_>) -> Self {
        let order = self.dependency_order(hidden, |index, cycle| {
            let message = format!("{label} 循環引用：{cycle}");
            let diag = Diag::new(ErrorCode::E010, Span::default(), message);
            report(&self.parts[index], diag);
        });
        let names = order.iter().map(|&index| self.names[index].clone()).collect();
        let mut parts: Vec<_> = self.parts.into_iter().map(Some).collect();
        let parts = order.into_iter().filter_map(|index| parts[index].take()).collect();
        Self { names, parts }
    }

    /// 項目數量沒有上限，因此用明確的路徑，不用遞迴。
    fn dependency_order(
        &self,
        hidden: &[Arc<str>],
        mut report: impl FnMut(usize, String),
    ) -> Vec<usize> {
        let needs: Vec<_> = self.parts.iter().map(|part| self.references(part, hidden)).collect();
        let mut done = vec![false; self.parts.len()];
        let mut order = Vec::new();
        for start in 0..self.parts.len() {
            if done[start] {
                continue;
            }
            // 由外到內的項目，以及下一個要處理的引用
            let mut path = vec![(start, 0)];
            while let Some((index, next)) = path.last_mut() {
                let index = *index;
                let Some(&need) = needs[index].get(*next) else {
                    done[index] = true;
                    order.push(index);
                    path.pop();
                    continue;
                };
                *next += 1;
                if done[need] {
                    continue;
                }
                match path.iter().position(|(seen, _)| *seen == need) {
                    Some(start) => {
                        let cycle = path[start..].iter().map(|(index, _)| *index).chain([need]);
                        let cycle: Vec<_> = cycle.map(|index| &*self.names[index]).collect();
                        report(need, cycle.join(" → "));
                    }
                    None => path.push((need, 0)),
                }
            }
        }
        order
    }

    fn references(&self, part: &Part, hidden: &[Arc<str>]) -> Vec<usize> {
        fn visit<'e>(expr: &'e Expr, found: &mut Vec<&'e str>) {
            if let ExprKind::Ident(text) = &expr.kind {
                found.push(text);
            }
            for child in expr.children() {
                visit(child, found);
            }
        }
        let mut identifiers = Vec::new();
        if let Some(ast) = &part.ast {
            visit(&ast.root, &mut identifiers);
        }
        let mut found = Vec::new();
        for text in identifiers {
            if hidden.iter().any(|name| **name == *text) {
                continue;
            }
            let index = self.names.iter().position(|name| **name == *text);
            found.extend(index.filter(|index| !found.contains(index)));
        }
        found
    }
}

/// `let` 在用到時才求值，遞迴深度會疊加，所以引用的定義也要算進深度上限。
fn check_depth(parts: &[Part], let_names: &[Arc<str>], max_depth: usize, report: Report<'_>) {
    fn depth(expr: &Expr, lets: &[(&Arc<str>, usize)]) -> usize {
        let referenced = match &expr.kind {
            ExprKind::Ident(text) => lets.iter().find(|(name, _)| ***name == **text),
            _ => None,
        };
        let children = expr.children().into_iter().map(|child| depth(child, lets)).max();
        1 + referenced.map_or(0, |(_, depth)| *depth).max(children.unwrap_or(0))
    }

    let mut lets = Vec::new();
    let mut names = let_names.iter();
    for part in parts {
        let mut total = part.ast.as_ref().map_or(0, |ast| depth(&ast.root, &lets));
        if total > max_depth {
            let span = part.ast.as_ref().map_or(Span::default(), |ast| ast.root.span);
            let message = format!("加上引用的 `let` 後，巢狀超過上限 {max_depth} 層");
            let diag = Diag::new(ErrorCode::E013, span, message);
            report(part, diag.help("減少 `let` 之間一層一層的引用"));
            // 已經回報，用到它的地方不再重複
            total = 0;
        }
        if part.scope == Scope::Let {
            lets.extend(names.next().map(|name| (name, total)));
        }
    }
}

fn check_type<'o>(
    env: &Env,
    parsed: &ParsedRule<'_>,
    message: &Arc<str>,
    fields: impl Fn(usize) -> Fields<'o>,
) -> Result<CompiledRule, Vec<Located>> {
    let mut diags: Vec<Located> = Vec::new();
    let mut missing = BTreeSet::new();
    let mut lets: Vec<_> = parsed.let_names.iter().map(Named::new).collect();
    let mut emits: Vec<_> = parsed.emit_names.iter().map(Named::new).collect();

    let (mut group_by, mut when, mut evidence) = (Vec::new(), None, None);
    let (mut compiled_lets, mut compiled_emits) = (Vec::new(), Vec::new());
    for (index, part) in parsed.parts.iter().enumerate() {
        // 沒有 AST 的段落已經回報過語法錯誤，呼叫端不會使用這份結果
        let Some(ast) = &part.ast else {
            match part.scope {
                Scope::Let => compiled_lets.push(None),
                Scope::Emit => compiled_emits.push(None),
                _ => {}
            }
            continue;
        };
        let names = Names { lets: &lets, emits: &emits };
        let mut checker = Checker::new(env, message.clone(), part.scope, names, fields(index));
        let node = checker.check(&ast.root);
        if !node.ty.is_unknown() {
            checker.diags.extend(check_result(part.scope, &node));
        }
        let path = checker.path(&ast.root);
        diags.extend(checker.diags.into_iter().map(|diag| (index, diag)));
        missing.extend(checker.missing);

        let compiled = CompiledExpr {
            source: part.source.clone(),
            enumeration: node.ty.enumeration(&env.schema).cloned(),
            root: node.clone().fold(),
        };
        let define = |items: &mut [Named], compiled: &mut Vec<_>, expr| {
            let item = &mut items[compiled.len()];
            (item.node, item.path) = (Some(node), path);
            compiled.push(Some((item.name.clone(), expr)));
        };
        match part.scope {
            Scope::GroupBy => group_by.push(compiled),
            Scope::When => when = Some(compiled),
            Scope::Evidence => evidence = Some(compiled),
            Scope::Let => define(&mut lets, &mut compiled_lets, compiled),
            Scope::Emit => define(&mut emits, &mut compiled_emits, compiled),
        }
    }
    let lets: Option<Vec<_>> = compiled_lets.into_iter().collect();
    let emit: Option<Vec<_>> = compiled_emits.into_iter().collect();
    match (when, lets, emit) {
        (Some(when), Some(lets), Some(emit)) if diags.is_empty() => Ok(CompiledRule {
            id: parsed.rule.id.as_str().into(),
            tags: parsed.rule.tags.clone().into(),
            message: message.clone(),
            group_by,
            lets,
            when,
            emit,
            evidence,
            missing: missing.into_iter().collect(),
        }),
        _ => Err(diags),
    }
}

/// 各段落可以接受的結果型別。
fn check_result(scope: Scope, node: &Node) -> Option<Diag> {
    let ty = &node.ty;
    if *ty == Ty::list(Ty::Undetermined) && scope != Scope::Evidence {
        return Some(Diag::new(ErrorCode::E005, node.span, "無法判斷空 list 的元素型別"));
    }
    let (accepted, expected) = match scope {
        Scope::Let => return None,
        Scope::GroupBy => {
            (ty.is_scalar() && *ty != Ty::Float, "`group_by` 要是純量，而且不可以是 float")
        }
        Scope::When => (*ty == Ty::Bool, "`when` 的結果要是 bool"),
        Scope::Emit => {
            let accepted = match ty {
                Ty::List(elem) => elem.is_scalar(),
                ty => ty.is_scalar(),
            };
            (accepted, "`emit` 的結果要是純量或純量 list")
        }
        Scope::Evidence => {
            let accepted = match ty {
                Ty::Record(_) => true,
                Ty::List(elem) => matches!(**elem, Ty::Record(_) | Ty::Undetermined),
                _ => false,
            };
            (accepted, "`evidence` 的結果要是這一批裡的 record")
        }
    };
    if accepted {
        return None;
    }
    let diag = Diag::new(ErrorCode::E014, node.span, format!("{expected}，這裡是 {ty}"));
    Some(match scope {
        Scope::Evidence => diag.help("例如 `last` 或 `prev.filter(p, p.score > 3)`"),
        _ => diag,
    })
}

#[cfg(test)]
#[path = "tests.rs"]
pub(crate) mod tests;
