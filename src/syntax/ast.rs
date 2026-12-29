//! 語法樹。

use jiff::SignedDuration;

use super::span::Span;

/// 同一個運算式內連續編號的節點識別碼。
pub(crate) type NodeId = usize;

/// 一段解析完成的運算式。
#[derive(Clone, Debug)]
pub(crate) struct Ast {
    pub(crate) root: Expr,
    pub(crate) node_count: usize,
}

#[derive(Clone, Debug)]
pub(crate) struct Expr {
    pub(crate) id: NodeId,
    pub(crate) span: Span,
    /// 以此節點為根的樹高，葉節點為 1
    pub(crate) depth: usize,
    pub(crate) kind: ExprKind,
}

#[derive(Clone, Debug)]
pub(crate) enum ExprKind {
    Bool(bool),
    Int(i64),
    /// 超過 i64 上限的整數常數
    UInt(u64),
    Float(f64),
    Str(String),
    Duration(SignedDuration),
    Ident(String),
    List(Vec<Expr>),
    Not(Box<Expr>),
    Negate(Box<Expr>),
    /// 以多子節點表示，長串條件才不會累積深度
    And(Vec<Expr>),
    Or(Vec<Expr>),
    Binary(BinaryOp, Box<Expr>, Box<Expr>),
    Conditional(Box<Expr>, Box<Expr>, Box<Expr>),
    Field(Box<Expr>, Name),
    Index(Box<Expr>, Box<Expr>),
    Call(Name, Vec<Expr>),
    Method(Box<Expr>, Name, Vec<Expr>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Name {
    pub(crate) text: String,
    pub(crate) span: Span,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BinaryOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    In,
}

impl BinaryOp {
    pub(crate) fn symbol(self) -> &'static str {
        match self {
            Self::Add => "+",
            Self::Sub => "-",
            Self::Mul => "*",
            Self::Div => "/",
            Self::Rem => "%",
            Self::Eq => "==",
            Self::Ne => "!=",
            Self::Lt => "<",
            Self::Le => "<=",
            Self::Gt => ">",
            Self::Ge => ">=",
            Self::In => "in",
        }
    }
}

impl Expr {
    /// 走訪直接子節點。
    pub(crate) fn children(&self) -> Vec<&Expr> {
        match &self.kind {
            ExprKind::Bool(_)
            | ExprKind::Int(_)
            | ExprKind::UInt(_)
            | ExprKind::Float(_)
            | ExprKind::Str(_)
            | ExprKind::Duration(_)
            | ExprKind::Ident(_) => Vec::new(),
            ExprKind::List(items) | ExprKind::And(items) | ExprKind::Or(items) => {
                items.iter().collect()
            }
            ExprKind::Call(_, args) => args.iter().collect(),
            ExprKind::Not(inner) | ExprKind::Negate(inner) | ExprKind::Field(inner, _) => {
                vec![inner]
            }
            ExprKind::Binary(_, left, right) | ExprKind::Index(left, right) => vec![left, right],
            ExprKind::Conditional(condition, yes, no) => vec![condition, yes, no],
            ExprKind::Method(receiver, _, args) => {
                std::iter::once(&**receiver).chain(args).collect()
            }
        }
    }
}
