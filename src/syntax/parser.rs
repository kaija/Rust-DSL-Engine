//! token 轉成 AST，遞迴下降。

use super::{
    UNSUPPORTED,
    ast::{Ast, BinaryOp, Expr, ExprKind, Name},
    lexer::{Token, TokenKind, tokenize},
    span::Span,
};
use crate::error::{Diag, ErrorCode};

const COMPARISONS: [(&str, BinaryOp); 6] = [
    ("==", BinaryOp::Eq),
    ("!=", BinaryOp::Ne),
    ("<=", BinaryOp::Le),
    (">=", BinaryOp::Ge),
    ("<", BinaryOp::Lt),
    (">", BinaryOp::Gt),
];
const ADDITIVE: [(&str, BinaryOp); 2] = [("+", BinaryOp::Add), ("-", BinaryOp::Sub)];
const MULTIPLICATIVE: [(&str, BinaryOp); 3] =
    [("*", BinaryOp::Mul), ("/", BinaryOp::Div), ("%", BinaryOp::Rem)];

/// 解析一段運算式；第一個語法錯誤就停止。
pub(crate) fn parse(source: &str, max_len: usize, max_depth: usize) -> Result<Ast, Diag> {
    let tokens = tokenize(source, max_len)?;
    let mut parser = Parser { tokens, position: 0, next_id: 0, nesting: 0, max_depth };
    let root = parser.expression()?;
    if parser.peek().kind != TokenKind::End {
        return Err(parser.unexpected("運算子或結尾"));
    }
    Ok(Ast { root, node_count: parser.next_id })
}

struct Parser {
    tokens: Vec<Token>,
    position: usize,
    next_id: usize,
    /// 目前的遞迴層數。括號不會增加樹高，所以要另外計算
    nesting: usize,
    max_depth: usize,
}

impl Parser {
    fn peek(&self) -> &Token {
        // tokenize 保證最後一個是 End，advance 不會越過它
        &self.tokens[self.position]
    }

    fn advance(&mut self) -> Token {
        let token = self.peek().clone();
        if token.kind != TokenKind::End {
            self.position += 1;
        }
        token
    }

    fn at(&self, symbol: &str) -> bool {
        matches!(&self.peek().kind, TokenKind::Symbol(s) if *s == symbol)
    }

    fn eat(&mut self, symbol: &str) -> Option<Span> {
        self.at(symbol).then(|| self.advance().span)
    }

    fn expect(&mut self, symbol: &str) -> Result<Span, Diag> {
        self.eat(symbol).ok_or_else(|| self.unexpected(&format!("`{symbol}`")))
    }

    fn unexpected(&self, expected: &str) -> Diag {
        let token = self.peek();
        let found = match &token.kind {
            TokenKind::Ident(name) => format!("`{name}`"),
            TokenKind::Int(_) | TokenKind::Float(_) => "數字".into(),
            TokenKind::Str(_) => "字串".into(),
            TokenKind::Duration(_) => "時長".into(),
            TokenKind::Symbol(symbol) => format!("`{symbol}`"),
            TokenKind::Variable => return self.unsupported_variable(),
            TokenKind::End => "運算式結尾".into(),
        };
        let error =
            Diag::new(ErrorCode::E001, token.span, format!("這裡應該是{expected}，卻遇到{found}"));
        match &token.kind {
            TokenKind::Symbol("=") => error.help("比較相等要寫成 `==`"),
            TokenKind::Symbol("??") => Diag::new(ErrorCode::E015, token.span, "尚未支援 `??`")
                .help("缺值會讀成預設值；要另給預設值請寫 `has(x) ? x : 預設值`"),
            TokenKind::Ident(name) => match name.as_str() {
                "and" | "AND" => error.help("「而且」要寫成 `&&`"),
                "or" | "OR" => error.help("「或」要寫成 `||`"),
                _ => error,
            },
            _ => error,
        }
    }

    fn unsupported_variable(&self) -> Diag {
        Diag::new(ErrorCode::E015, self.peek().span, "尚未支援外傳變數")
            .help("比對同一批資料請用 `last` 的欄位，例如 `p.company_id == last.company_id`")
    }

    fn too_deep(&self, span: Span) -> Diag {
        let message = format!("運算式巢狀超過上限 {} 層", self.max_depth);
        Diag::new(ErrorCode::E013, span, message).help("把部分條件拆成另一條規則")
    }

    fn node(&mut self, span: Span, kind: ExprKind) -> Result<Expr, Diag> {
        let mut expr = Expr { id: self.next_id, span, depth: 1, kind };
        expr.depth += expr.children().iter().map(|child| child.depth).max().unwrap_or(0);
        if expr.depth > self.max_depth {
            return Err(self.too_deep(span));
        }
        self.next_id += 1;
        Ok(expr)
    }

    fn expression(&mut self) -> Result<Expr, Diag> {
        self.nesting += 1;
        if self.nesting > self.max_depth {
            return Err(self.too_deep(self.peek().span));
        }
        let condition = self.or()?;
        let result = if self.eat("?").is_some() {
            let yes = self.expression()?;
            self.expect(":")?;
            let no = self.expression()?;
            let span = condition.span.to(no.span);
            let kind = ExprKind::Conditional(condition.into(), yes.into(), no.into());
            self.node(span, kind)?
        } else {
            condition
        };
        self.nesting -= 1;
        Ok(result)
    }

    fn or(&mut self) -> Result<Expr, Diag> {
        let items = self.chain("||", Self::and)?;
        self.join(items, ExprKind::Or)
    }

    fn and(&mut self) -> Result<Expr, Diag> {
        let items = self.chain("&&", Self::comparison)?;
        self.join(items, ExprKind::And)
    }

    fn chain(
        &mut self,
        symbol: &str,
        next: fn(&mut Self) -> Result<Expr, Diag>,
    ) -> Result<Vec<Expr>, Diag> {
        let mut items = vec![next(self)?];
        while self.eat(symbol).is_some() {
            items.push(next(self)?);
        }
        Ok(items)
    }

    /// 只有一項時就是該項本身。
    fn join(
        &mut self,
        mut items: Vec<Expr>,
        kind: fn(Vec<Expr>) -> ExprKind,
    ) -> Result<Expr, Diag> {
        if items.len() == 1 {
            return Ok(items.remove(0));
        }
        let span = items[0].span.to(items[items.len() - 1].span);
        self.node(span, kind(items))
    }

    fn comparison(&mut self) -> Result<Expr, Diag> {
        let left = self.additive()?;
        let Some(op) = self.eat_comparison() else { return Ok(left) };
        let right = self.additive()?;
        let after = self.peek().span;
        if self.eat_comparison().is_some() {
            return Err(Diag::new(ErrorCode::E001, after, "比較運算子不可以連著寫")
                .help("`a < b < c` 要寫成 `a < b && b < c`"));
        }
        self.binary(op, left, right)
    }

    fn eat_comparison(&mut self) -> Option<BinaryOp> {
        if matches!(&self.peek().kind, TokenKind::Ident(name) if name == "in") {
            self.advance();
            return Some(BinaryOp::In);
        }
        self.eat_operator(&COMPARISONS)
    }

    fn eat_operator(&mut self, operators: &[(&str, BinaryOp)]) -> Option<BinaryOp> {
        let (_, op) = operators.iter().find(|(symbol, _)| self.at(symbol))?;
        self.advance();
        Some(*op)
    }

    fn additive(&mut self) -> Result<Expr, Diag> {
        let mut left = self.multiplicative()?;
        while let Some(op) = self.eat_operator(&ADDITIVE) {
            let right = self.multiplicative()?;
            left = self.binary(op, left, right)?;
        }
        Ok(left)
    }

    fn multiplicative(&mut self) -> Result<Expr, Diag> {
        let mut left = self.unary()?;
        while let Some(op) = self.eat_operator(&MULTIPLICATIVE) {
            let right = self.unary()?;
            left = self.binary(op, left, right)?;
        }
        Ok(left)
    }

    fn binary(&mut self, op: BinaryOp, left: Expr, right: Expr) -> Result<Expr, Diag> {
        let span = left.span.to(right.span);
        self.node(span, ExprKind::Binary(op, left.into(), right.into()))
    }

    fn unary(&mut self) -> Result<Expr, Diag> {
        let mut operators = Vec::new();
        while let TokenKind::Symbol(symbol @ ("!" | "-")) = self.peek().kind {
            operators.push((symbol, self.advance().span));
        }
        let literal = matches!(
            self.peek().kind,
            TokenKind::Int(_) | TokenKind::Float(_) | TokenKind::Duration(_)
        );
        let mut expr = self.postfix()?;
        for (index, (symbol, span)) in operators.into_iter().rev().enumerate() {
            let span = span.to(expr.span);
            // 緊鄰數字的負號併入常數，`-9223372036854775808` 才寫得出來
            let negated = (index == 0 && literal && symbol == "-").then(|| negate(&expr.kind));
            expr = match negated.flatten() {
                Some(kind) => self.node(span, kind)?,
                None if symbol == "!" => self.node(span, ExprKind::Not(expr.into()))?,
                None => self.node(span, ExprKind::Negate(expr.into()))?,
            };
        }
        Ok(expr)
    }

    fn postfix(&mut self) -> Result<Expr, Diag> {
        let mut expr = self.primary()?;
        loop {
            if self.eat(".").is_some() {
                let name = self.name()?;
                expr = if self.at("(") {
                    let (args, end) = self.arguments()?;
                    let span = expr.span.to(end);
                    self.node(span, ExprKind::Method(expr.into(), name, args))?
                } else {
                    let span = expr.span.to(name.span);
                    self.node(span, ExprKind::Field(expr.into(), name))?
                };
            } else if self.eat("[").is_some() {
                let index = self.expression()?;
                let span = expr.span.to(self.expect("]")?);
                expr = self.node(span, ExprKind::Index(expr.into(), index.into()))?;
            } else {
                return Ok(expr);
            }
        }
    }

    fn name(&mut self) -> Result<Name, Diag> {
        let TokenKind::Ident(text) = &self.peek().kind else {
            return Err(self.unexpected("欄位或方法名稱"));
        };
        let text = text.clone();
        Ok(Name { text, span: self.advance().span })
    }

    /// 括號內的參數，回傳右括號的位置。
    fn arguments(&mut self) -> Result<(Vec<Expr>, Span), Diag> {
        self.expect("(")?;
        self.items(")")
    }

    fn items(&mut self, close: &str) -> Result<(Vec<Expr>, Span), Diag> {
        let mut items = Vec::new();
        loop {
            if let Some(end) = self.eat(close) {
                return Ok((items, end));
            }
            items.push(self.expression()?);
            if self.eat(",").is_none() && !self.at(close) {
                return Err(self.unexpected(&format!("`,` 或 `{close}`")));
            }
        }
    }

    fn primary(&mut self) -> Result<Expr, Diag> {
        let token = self.peek().clone();
        let kind = match token.kind {
            TokenKind::Int(value) => {
                i64::try_from(value).map_or(ExprKind::UInt(value), ExprKind::Int)
            }
            TokenKind::Float(value) => ExprKind::Float(value),
            TokenKind::Str(text) => ExprKind::Str(text),
            TokenKind::Duration(value) => ExprKind::Duration(value),
            TokenKind::Ident(name) => return self.identifier(name, token.span),
            TokenKind::Symbol("(") => {
                self.advance();
                let mut inner = self.expression()?;
                inner.span = token.span.to(self.expect(")")?);
                return Ok(inner);
            }
            TokenKind::Symbol("[") => {
                self.advance();
                let (items, end) = self.items("]")?;
                return self.node(token.span.to(end), ExprKind::List(items));
            }
            TokenKind::Variable | TokenKind::Symbol(_) | TokenKind::End => {
                return Err(self.unexpected("一個值"));
            }
        };
        self.advance();
        self.node(token.span, kind)
    }

    fn identifier(&mut self, text: String, span: Span) -> Result<Expr, Diag> {
        if UNSUPPORTED.contains(&text.as_str()) {
            let help = match text.as_str() {
                "null" => "缺值會讀成型別預設值，要判斷有沒有值請用 `has(...)`",
                "let" => "要重複使用的值請放在規則的 `let` 段",
                _ => "條件運算式請寫 `條件 ? a : b`",
            };
            let message = format!("尚未支援 `{text}`");
            return Err(Diag::new(ErrorCode::E015, span, message).help(help));
        }
        if text == "in" {
            return Err(self.unexpected("一個值"));
        }
        self.advance();
        if self.at("(") {
            let (args, end) = self.arguments()?;
            return self.node(span.to(end), ExprKind::Call(Name { text, span }, args));
        }
        let kind = match text.as_str() {
            "true" => ExprKind::Bool(true),
            "false" => ExprKind::Bool(false),
            _ => ExprKind::Ident(text),
        };
        self.node(span, kind)
    }
}

fn negate(kind: &ExprKind) -> Option<ExprKind> {
    match kind {
        ExprKind::Int(value) => Some(ExprKind::Int(-value)),
        ExprKind::UInt(value) if *value == i64::MIN.unsigned_abs() => Some(ExprKind::Int(i64::MIN)),
        ExprKind::Float(value) => Some(ExprKind::Float(-value)),
        ExprKind::Duration(value) => value.checked_neg().map(ExprKind::Duration),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    /// 以完整括號表示，用來檢查優先順序。
    fn show(expr: &Expr) -> String {
        let join = |items: &[Expr], by: &str| items.iter().map(show).collect::<Vec<_>>().join(by);
        match &expr.kind {
            ExprKind::Bool(v) => v.to_string(),
            ExprKind::Int(v) => v.to_string(),
            ExprKind::UInt(v) => format!("{v}u"),
            ExprKind::Float(v) => format!("{v:?}"),
            ExprKind::Str(v) => format!("{v:?}"),
            ExprKind::Duration(v) => v.to_string(),
            ExprKind::Ident(v) => v.clone(),
            ExprKind::List(items) => format!("[{}]", join(items, ", ")),
            ExprKind::Not(e) => format!("(!{})", show(e)),
            ExprKind::Negate(e) => format!("(-{})", show(e)),
            ExprKind::And(items) => format!("({})", join(items, " && ")),
            ExprKind::Or(items) => format!("({})", join(items, " || ")),
            ExprKind::Binary(op, a, b) => format!("({} {} {})", show(a), op.symbol(), show(b)),
            ExprKind::Conditional(c, a, b) => format!("({} ? {} : {})", show(c), show(a), show(b)),
            ExprKind::Field(e, name) => format!("{}.{}", show(e), name.text),
            ExprKind::Index(e, i) => format!("{}[{}]", show(e), show(i)),
            ExprKind::Call(name, args) => format!("{}({})", name.text, join(args, ", ")),
            ExprKind::Method(e, name, args) => {
                format!("{}.{}({})", show(e), name.text, join(args, ", "))
            }
        }
    }

    fn ok(source: &str) -> String {
        show(&parse(source, 65536, 64).unwrap().root)
    }

    /// 回傳錯誤代碼、被標記的原始碼、建議。
    fn error(source: &str) -> (ErrorCode, &str, String) {
        let error = parse(source, 65536, 64).unwrap_err();
        (error.code, error.span.text(source), error.help.unwrap_or_default())
    }

    #[test]
    fn precedence_and_associativity() {
        assert_eq!(ok("a || b && c || d"), "(a || (b && c) || d)");
        assert_eq!(ok("a && b == c + d * e"), "(a && (b == (c + (d * e))))");
        assert_eq!(ok("a - b - c"), "((a - b) - c)");
        assert_eq!(ok("a / b * c % d"), "(((a / b) * c) % d)");
        assert_eq!(ok("!a.b && -c[0] < 1"), "((!a.b) && ((-c[0]) < 1))");
        assert_eq!(ok("!!a"), "(!(!a))");
        assert_eq!(ok("a ? b : c ? d : e"), "(a ? b : (c ? d : e))");
        assert_eq!(ok("a || b ? c : d"), "((a || b) ? c : d)");
        assert_eq!(ok("(a || b) && c"), "((a || b) && c)");
        assert_eq!(ok("a + 1 in [1, 2,]"), "((a + 1) in [1, 2])");
    }

    #[test]
    fn calls_and_methods() {
        assert_eq!(
            ok("prev.count(p, p.in == last.type) > 3"),
            "(prev.count(p, (p.in == last.type)) > 3)"
        );
        assert_eq!(ok("now() - 1h"), "(now() - PT1H)");
        assert_eq!(ok("m[\"k\"].f(1).g"), "m[\"k\"].f(1).g");
    }

    #[test]
    fn negative_literals() {
        assert_eq!(ok("-9223372036854775808"), "-9223372036854775808");
        assert_eq!(ok("9223372036854775808"), "9223372036854775808u");
        assert_eq!(ok("a - 1"), "(a - 1)");
        assert_eq!(ok("--1"), "(--1)");
        assert_eq!(ok("-1.5 + -2h"), "(-1.5 + -PT2H)");
        assert_eq!(ok("-1.abs()"), "(-1.abs())");
    }

    #[test]
    fn spans() {
        let ast = parse("a && (b + c) > 1", 100, 64).unwrap();
        let ExprKind::And(items) = &ast.root.kind else { panic!("and") };
        let ExprKind::Binary(_, sum, _) = &items[1].kind else { panic!("comparison") };
        assert_eq!(sum.span.text("a && (b + c) > 1"), "(b + c)");
        assert_eq!(ast.node_count, 7);
    }

    #[test]
    fn syntax_errors() {
        assert_eq!(error("a < b < c").1, "<");
        assert!(error("a < b < c").2.contains("&&"));
        assert_eq!(error("a = b"), (ErrorCode::E001, "=", "比較相等要寫成 `==`".into()));
        assert_eq!(error("a and b").2, "「而且」要寫成 `&&`");
        assert_eq!(error("f(a b)").1, "b");
        assert_eq!(error("a +").1, "");
        assert_eq!(error("(a").0, ErrorCode::E001);
        assert_eq!(error("").0, ErrorCode::E001);
        assert_eq!(error("a..b").1, ".");
        assert_eq!(error("[,]").1, ",");
    }

    #[test]
    fn reserved_syntax() {
        for (source, marked) in [
            ("last.a == $company_id", "$company_id"),
            ("a ?? b", "??"),
            ("a == null", "null"),
            ("let x", "let"),
            ("if(a, b, c)", "if"),
        ] {
            let (code, text, help) = error(source);
            assert_eq!((code, text), (ErrorCode::E015, marked), "{source}");
            assert!(!help.is_empty(), "{source}");
        }
        // 接在 `.` 後面就只是欄位名稱
        assert_eq!(ok("last.null"), "last.null");
    }

    #[test]
    fn depth_limits() {
        ok(&vec!["a"; 200].join(" && "));
        ok(&vec!["a"; 60].join(" + "));
        let deep = [
            format!("{}a{}", "(".repeat(100), ")".repeat(100)),
            format!("{}a{}", "[".repeat(100), "]".repeat(100)),
            format!("{}a{}", "f(".repeat(100), ")".repeat(100)),
            format!("{}a", "!".repeat(100)),
            format!("a{}", ".b".repeat(100)),
            vec!["a"; 100].join(" + "),
            format!("{}a", "a ? a : ".repeat(100)),
            "(".repeat(30_000),
            format!("{}a", "!".repeat(30_000)),
        ];
        for source in deep {
            assert_eq!(error(&source).0, ErrorCode::E013, "{}", &source[..20]);
        }
    }

    proptest! {
        #[test]
        fn arbitrary_text_never_panics(source in ".{0,80}") {
            let _ = parse(&source, 65536, 64);
        }

        #[test]
        fn arbitrary_tokens_never_panic(parts in prop::collection::vec(prop::sample::select(vec![
            "a", "last", ".", "(", ")", "[", "]", ",", "&&", "||", "!", "-", "+", "/", "==", "<",
            "in", "?", ":", "1", "2.5", "1h", "\"s\"", "true", "$x", "??", "null", "=", " ", "中",
        ]), 0..40)) {
            let _ = parse(&parts.concat(), 65536, 64);
        }
    }
}
