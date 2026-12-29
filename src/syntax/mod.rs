//! 規則字串到 AST。

pub(crate) mod ast;
pub(crate) mod lexer;
pub(crate) mod parser;
pub(crate) mod span;

/// 可以直接使用的名稱與常數，不能當作 lambda 參數或 emit 名稱。
pub(crate) const KEYWORDS: [&str; 7] = ["true", "false", "in", "last", "prev", "records", "msg"];

/// 保留給之後版本的識別字。
pub(crate) const UNSUPPORTED: [&str; 3] = ["null", "let", "if"];

/// 是否為合法識別字，且不是保留字。
pub(crate) fn is_free_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(is_identifier_start)
        && chars.all(is_identifier_part)
        && !KEYWORDS.contains(&name)
        && !UNSUPPORTED.contains(&name)
}

fn is_identifier_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_'
}

fn is_identifier_part(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}
