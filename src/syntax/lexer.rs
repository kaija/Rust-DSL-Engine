//! 字串切成 token。

use jiff::SignedDuration;

use super::{is_identifier_part, is_identifier_start, span::Span};
use crate::error::{Diag, ErrorCode};

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum TokenKind {
    Ident(String),
    Int(u64),
    Float(f64),
    Str(String),
    Duration(SignedDuration),
    /// 運算子與標點
    Symbol(&'static str),
    /// `$name`，尚未支援
    Variable,
    End,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Token {
    pub(crate) kind: TokenKind,
    pub(crate) span: Span,
}

/// 較長的要排在前面。
const SYMBOLS: [&str; 26] = [
    "&&", "||", "==", "!=", "<=", ">=", "??", "<", ">", "!", "+", "-", "*", "/", "%", "?", ":",
    ".", ",", "(", ")", "[", "]", "{", "}", "=",
];

/// 時長單位與對應的毫秒數，由大到小。
const UNITS: [(&str, i64); 6] = [
    ("w", 7 * 86_400_000),
    ("d", 86_400_000),
    ("h", 3_600_000),
    ("m", 60_000),
    ("s", 1_000),
    ("ms", 1),
];

pub(crate) fn tokenize(source: &str, max_len: usize) -> Result<Vec<Token>, Diag> {
    if source.len() > max_len {
        let message = format!("運算式長度 {} 位元組，超過上限 {max_len}", source.len());
        return Err(Diag::new(ErrorCode::E013, Span::default(), message));
    }
    let mut lexer = Lexer { source, position: 0 };
    let mut tokens = Vec::new();
    loop {
        lexer.skip_blank();
        let start = lexer.position;
        let kind = lexer.next_kind()?;
        let end = kind == TokenKind::End;
        tokens.push(Token { kind, span: Span::new(start, lexer.position) });
        if end {
            return Ok(tokens);
        }
    }
}

struct Lexer<'s> {
    source: &'s str,
    position: usize,
}

impl<'s> Lexer<'s> {
    fn rest(&self) -> &'s str {
        &self.source[self.position..]
    }

    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    fn take_while(&mut self, accept: impl Fn(char) -> bool) -> &'s str {
        let rest = self.rest();
        let length = rest.find(|c| !accept(c)).unwrap_or(rest.len());
        self.position += length;
        &rest[..length]
    }

    fn error(&self, start: usize, message: impl Into<String>) -> Diag {
        Diag::new(ErrorCode::E001, Span::new(start, self.position), message)
    }

    fn skip_blank(&mut self) {
        loop {
            self.take_while(char::is_whitespace);
            if !self.rest().starts_with("//") {
                return;
            }
            self.take_while(|c| c != '\n');
        }
    }

    fn next_kind(&mut self) -> Result<TokenKind, Diag> {
        let start = self.position;
        let Some(first) = self.peek() else { return Ok(TokenKind::End) };
        if first.is_ascii_digit() {
            return self.number();
        }
        if first == '"' || first == '\'' {
            return self.string(start, false);
        }
        if first == 'r' && matches!(self.rest().as_bytes().get(1), Some(b'"' | b'\'')) {
            self.position += 1;
            return self.string(start, true);
        }
        if is_identifier_start(first) {
            return Ok(TokenKind::Ident(self.take_while(is_identifier_part).to_owned()));
        }
        if first == '$' {
            self.position += 1;
            self.take_while(is_identifier_part);
            return Ok(TokenKind::Variable);
        }
        if let Some(symbol) = SYMBOLS.iter().find(|symbol| self.rest().starts_with(**symbol)) {
            self.position += symbol.len();
            return Ok(TokenKind::Symbol(symbol));
        }
        self.position += first.len_utf8();
        let error = self.error(start, format!("無法辨識的字元 `{first}`"));
        Err(match first {
            '&' => error.help("「而且」要寫成 `&&`"),
            '|' => error.help("「或」要寫成 `||`"),
            '“' | '”' | '‘' | '’' => error.help("請改用半形引號 `\"`"),
            _ => error,
        })
    }

    fn number(&mut self) -> Result<TokenKind, Diag> {
        let start = self.position;
        let digits = self.take_while(is_digit);
        let bytes = self.source.as_bytes();
        let digit_at = |index: usize| bytes.get(index).is_some_and(u8::is_ascii_digit);

        let mut float = false;
        if self.peek() == Some('.') && digit_at(self.position + 1) {
            float = true;
            self.position += 1;
            self.take_while(is_digit);
        }
        if matches!(self.peek(), Some('e' | 'E')) {
            let signed = matches!(bytes.get(self.position + 1), Some(b'+' | b'-'));
            let exponent = self.position + 1 + usize::from(signed);
            if digit_at(exponent) {
                float = true;
                self.position = exponent;
                self.take_while(is_digit);
            }
        }

        if !self.peek().is_some_and(is_identifier_part) {
            let text = self.source[start..self.position].replace('_', "");
            if float {
                let value = text.parse().ok().filter(|value: &f64| value.is_finite());
                return value
                    .map(TokenKind::Float)
                    .ok_or_else(|| self.error(start, "浮點數超出範圍"));
            }
            return text
                .parse()
                .map(TokenKind::Int)
                .map_err(|_| self.error(start, "整數超出 64 位元範圍"));
        }
        if float {
            self.take_while(is_identifier_part);
            return Err(self
                .error(start, "數字後面不可以直接接文字")
                .help("時長只能用整數，例如 `1h30m`"));
        }
        self.duration(start, digits)
    }

    /// 讀到第一段數字之後，繼續讀「單位、數字、單位……」。
    fn duration(&mut self, start: usize, first_digits: &str) -> Result<TokenKind, Diag> {
        let mut digits = first_digits;
        let mut total: i64 = 0;
        let mut next_unit = 0;
        loop {
            let unit = self.take_while(|c| c.is_ascii_alphabetic());
            let Some(index) = UNITS.iter().position(|(name, _)| *name == unit) else {
                self.take_while(is_identifier_part);
                return Err(self
                    .error(start, "數字後面不可以直接接文字")
                    .help("時長單位有 `w` `d` `h` `m` `s` `ms`，例如 `1h30m`"));
            };
            if index < next_unit {
                self.take_while(is_identifier_part);
                return Err(self.error(start, "時長的單位要由大到小，而且各出現一次"));
            }
            next_unit = index + 1;
            let part = digits.replace('_', "").parse::<i64>().ok();
            total = part
                .and_then(|part| part.checked_mul(UNITS[index].1))
                .and_then(|part| total.checked_add(part))
                .ok_or_else(|| self.error(start, "時長超出範圍"))?;

            digits = self.take_while(is_digit);
            if digits.is_empty() {
                return Ok(TokenKind::Duration(SignedDuration::from_millis(total)));
            }
        }
    }

    fn string(&mut self, start: usize, raw: bool) -> Result<TokenKind, Diag> {
        let Some(quote) = self.peek() else { return Err(self.error(start, "字串沒有開頭")) };
        self.position += 1;
        let mut text = String::new();
        loop {
            let position = self.position;
            let Some(c) = self.peek().filter(|c| *c != '\n') else {
                return Err(self.error(start, "字串沒有結尾").help(format!("補上 `{quote}`")));
            };
            self.position += c.len_utf8();
            match c {
                _ if c == quote => return Ok(TokenKind::Str(text)),
                '\\' if !raw => text.push(self.escape(position)?),
                _ => text.push(c),
            }
        }
    }

    fn escape(&mut self, start: usize) -> Result<char, Diag> {
        let next = self.peek();
        self.position += next.map_or(0, char::len_utf8);
        match next {
            Some(c @ ('\\' | '"' | '\'')) => Ok(c),
            Some('n') => Ok('\n'),
            Some('r') => Ok('\r'),
            Some('t') => Ok('\t'),
            Some('u') => {
                if self.peek() == Some('{') {
                    self.position += 1;
                    let digits = self.take_while(|c| c.is_ascii_hexdigit());
                    if self.peek() == Some('}') {
                        self.position += 1;
                        let code = u32::from_str_radix(digits, 16).ok();
                        if let Some(c) = code.and_then(char::from_u32) {
                            return Ok(c);
                        }
                    }
                }
                Err(self.error(start, "無效的 Unicode 跳脫").help("寫法是 `\\u{1F600}`"))
            }
            _ => Err(self
                .error(start, "無效的跳脫字元")
                .help("要保留反斜線請用原始字串，例如 `r\"\\d+\"`")),
        }
    }
}

fn is_digit(c: char) -> bool {
    c.is_ascii_digit() || c == '_'
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(source: &str) -> Vec<TokenKind> {
        let mut tokens = tokenize(source, 1000).unwrap();
        assert_eq!(tokens.pop().unwrap().kind, TokenKind::End);
        tokens.into_iter().map(|token| token.kind).collect()
    }

    fn one(source: &str) -> TokenKind {
        let mut kinds = kinds(source);
        assert_eq!(kinds.len(), 1, "{source}: {kinds:?}");
        kinds.remove(0)
    }

    /// 回傳錯誤訊息與被標記的原始碼。
    fn error(source: &str) -> (String, &str) {
        let error = tokenize(source, 1000).unwrap_err();
        assert_eq!(error.code, ErrorCode::E001);
        (error.message, error.span.text(source))
    }

    #[test]
    fn numbers() {
        assert_eq!(one("42"), TokenKind::Int(42));
        assert_eq!(one("1_000"), TokenKind::Int(1000));
        assert_eq!(one("18446744073709551615"), TokenKind::Int(u64::MAX));
        assert_eq!(one("1.5"), TokenKind::Float(1.5));
        assert_eq!(one("1e3"), TokenKind::Float(1000.0));
        assert_eq!(one("2.5e-1"), TokenKind::Float(0.25));
        let dot = TokenKind::Symbol(".");
        assert_eq!(kinds("2.first"), [TokenKind::Int(2), dot, TokenKind::Ident("first".into())]);
        assert_eq!(error("x 18446744073709551616").1, "18446744073709551616");
        assert_eq!(error("1e999").0, "浮點數超出範圍");
    }

    #[test]
    fn durations() {
        let millis = |source: &str| match one(source) {
            TokenKind::Duration(d) => d.as_millis(),
            other => panic!("{source}: {other:?}"),
        };
        assert_eq!(millis("500ms"), 500);
        assert_eq!(millis("30s"), 30_000);
        assert_eq!(millis("5m"), 300_000);
        assert_eq!(millis("1h30m"), 5_400_000);
        assert_eq!(millis("1m500ms"), 60_500);
        assert_eq!(millis("30d"), 30 * 86_400_000);
        assert_eq!(millis("2w"), 14 * 86_400_000);
        assert_eq!(error("30days").1, "30days");
        assert_eq!(error("30m1h").0, "時長的單位要由大到小，而且各出現一次");
        assert_eq!(error("1h1h").1, "1h1h");
        assert_eq!(error("1h30").1, "1h30");
        assert_eq!(error("1.5h").1, "1.5h");
        assert_eq!(error("999999999999999999w").0, "時長超出範圍");
    }

    #[test]
    fn strings() {
        let text = |source: &str| match one(source) {
            TokenKind::Str(text) => text,
            other => panic!("{source}: {other:?}"),
        };
        assert_eq!(text(r#""a\"b\\\n\u{1F600}""#), "a\"b\\\n😀");
        assert_eq!(text("'it\"s'"), "it\"s");
        assert_eq!(text(r#"r"\d+\.""#), r"\d+\.");
        assert_eq!(text("\"中文\""), "中文");
        assert_eq!(error("x == \"abc"), ("字串沒有結尾".into(), "\"abc"));
        assert_eq!(error("\"abc\ndef\"").1, "\"abc");
        assert_eq!(error(r#""a\qb""#), ("無效的跳脫字元".into(), r"\q"));
        assert_eq!(error(r#""\u{110000}""#).1, r"\u{110000}");
        assert_eq!(error("\"\\").0, "無效的跳脫字元");
    }

    #[test]
    fn symbols_comments_and_reserved() {
        let symbols = |source: &str| -> Vec<&str> {
            kinds(source)
                .into_iter()
                .filter_map(|kind| if let TokenKind::Symbol(s) = kind { Some(s) } else { None })
                .collect()
        };
        assert_eq!(symbols("a<=b&&!c // d && e\n|| f"), ["<=", "&&", "!", "||"]);
        assert_eq!(symbols("a ?? b ? c : d"), ["??", "?", ":"]);
        assert_eq!(one("$company_id"), TokenKind::Variable);
        assert_eq!(one("return"), TokenKind::Ident("return".into()));
        assert_eq!(error("a & b").1, "&");
        assert_eq!(error("a ＝ b").1, "＝");
    }

    #[test]
    fn length_limit() {
        assert_eq!(tokenize("1 + 1", 4).unwrap_err().code, ErrorCode::E013);
    }
}
