//! 編譯與執行期的錯誤型別。

use std::{fmt, ops::Range, sync::Arc};

use crate::{
    functions::FunctionError,
    record::RecordError,
    syntax::span::{Span, line_column},
};

/// 編譯錯誤的分類。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize)]
#[non_exhaustive]
pub enum ErrorCode {
    /// 語法錯誤
    E001,
    /// 未知識別字
    E002,
    /// 未知欄位
    E003,
    /// 缺欄位在不同型別間的型別不一致，需寫明 `message`
    E004,
    /// 型別不符，含未知 enum 名稱
    E005,
    /// 未知函數或方法
    E006,
    /// 參數個數或型別不符任何 overload
    E007,
    /// 常數參數無效
    E008,
    /// 名稱遮蔽或使用保留字
    E009,
    /// `let` 或 `emit` 循環引用
    E010,
    /// 未登記的 message type
    E011,
    /// 規則 id 空白或重複
    E012,
    /// 超出編譯期上限
    E013,
    /// 該段落不可使用此名稱或結果型別
    E014,
    /// 保留但未支援的語法
    E015,
}

/// 規則中的段落。
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Section {
    /// 規則本身，例如 id
    Rule,
    /// `message`
    Message,
    /// `group_by` 的第幾個運算式，從 0 開始
    GroupBy(usize),
    /// `let` 的一個定義
    Let(String),
    /// `when`
    When,
    /// `emit` 的一個項目
    Emit(String),
    /// `evidence`
    Evidence,
}

impl fmt::Display for Section {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Rule => f.write_str("rule"),
            Self::Message => f.write_str("message"),
            Self::GroupBy(index) => write!(f, "group_by[{index}]"),
            Self::Let(name) => write!(f, "let.{name}"),
            Self::When => f.write_str("when"),
            Self::Emit(name) => write!(f, "emit.{name}"),
            Self::Evidence => f.write_str("evidence"),
        }
    }
}

/// 尚未對應到規則的錯誤，語法與型別檢查共用。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Diag {
    pub(crate) code: ErrorCode,
    pub(crate) span: Span,
    pub(crate) message: String,
    pub(crate) help: Option<String>,
}

impl Diag {
    pub(crate) fn new(code: ErrorCode, span: Span, message: impl Into<String>) -> Self {
        Self { code, span, message: message.into(), help: None }
    }

    pub(crate) fn help(mut self, help: impl Into<String>) -> Self {
        self.help = Some(help.into());
        self
    }

    /// 有建議名稱時附上「你是否要找」。
    pub(crate) fn suggest(self, name: Option<&str>) -> Self {
        match name {
            Some(name) => self.help(format!("你是否要找 `{name}`？")),
            None => self,
        }
    }
}

/// 一個編譯錯誤。
#[derive(Clone, Debug, thiserror::Error)]
#[error("{rule_id}:{section}:{line}:{column}: {code:?} {message}")]
#[non_exhaustive]
pub struct CompileError {
    /// 規則 id
    pub rule_id: String,
    /// 出錯的段落
    pub section: Section,
    /// 錯誤分類
    pub code: ErrorCode,
    /// 行，從 1 開始
    pub line: u32,
    /// 欄，從 1 開始，以字元計
    pub column: u32,
    /// 在該段原始碼中的位元組範圍
    pub span: Range<usize>,
    /// 說明
    pub message: String,
    /// 修正建議
    pub help: Option<String>,
    /// 出錯的那一行原始碼；與運算式無關的錯誤為空
    pub source_line: String,
}

impl CompileError {
    pub(crate) fn new(rule_id: &str, section: Section, source: &str, diag: Diag) -> Self {
        let (line, column) = line_column(source, diag.span.start);
        let source_line = source.split('\n').nth(line as usize - 1).unwrap_or_default();
        Self {
            rule_id: rule_id.to_owned(),
            section,
            code: diag.code,
            line,
            column,
            span: diag.span.range(),
            message: diag.message,
            help: diag.help,
            source_line: source_line.trim_end_matches('\r').to_owned(),
        }
    }

    fn render(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "error[{:?}]: {}", self.code, self.message)?;
        let snippet = !matches!(self.section, Section::Rule | Section::Message);
        if snippet {
            let (line, column) = (self.line, self.column);
            writeln!(f, "  規則 {}，{} 第 {line} 行第 {column} 欄", self.rule_id, self.section)?;
            let gutter = " ".repeat(line.to_string().len());
            let before: String = self.source_line.chars().take(column as usize - 1).collect();
            let rest = self.source_line.get(before.len()..).unwrap_or_default();
            // 跨行的錯誤只標到行尾
            let marked = rest.get(..self.span.len()).unwrap_or(rest);
            let underline = "^".repeat(display_width(marked).max(1));
            writeln!(f, "{gutter} |")?;
            writeln!(f, "{line} | {}", self.source_line)?;
            writeln!(f, "{gutter} | {}{underline}", " ".repeat(display_width(&before)))?;
        } else {
            writeln!(f, "  規則 {}，{}", self.rule_id, self.section)?;
        }
        if let Some(help) = &self.help {
            writeln!(f, "  = 建議：{help}")?;
        }
        Ok(())
    }
}

/// 執行期錯誤的種類。
#[derive(Clone, Debug, PartialEq, serde::Serialize, thiserror::Error)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum RuleErrorKind {
    /// 除數為 0
    #[error("division by zero")]
    DivisionByZero,
    /// 整數或時間超出範圍
    #[error("integer or time overflow")]
    Overflow,
    /// 有限的輸入算出 NaN 或無限大
    #[error("result is not a finite number")]
    NonFinite,
    /// 轉型失敗
    #[error("conversion failed: {0}")]
    Conversion(String),
    /// 函數回報失敗
    #[error("function failed: {0}")]
    Function(String),
    /// 資料與 schema 不符
    #[error("record does not match schema: {0}")]
    Record(String),
    /// 超過步數上限
    #[error("step limit exceeded")]
    StepLimit,
    /// 超過字串長度上限
    #[error("string size limit exceeded")]
    StringLimit,
}

/// 一條規則求值時的錯誤。
#[derive(Clone, Debug, serde::Serialize, thiserror::Error)]
#[error("{rule_id}:{section}:{line}:{column}: {kind}")]
#[non_exhaustive]
pub struct RuleError {
    /// 規則 id
    pub rule_id: Arc<str>,
    /// 出錯的段落
    pub section: Section,
    /// 行，從 1 開始
    pub line: u32,
    /// 欄，從 1 開始，以字元計
    pub column: u32,
    /// `when` 是否已經成立；`true` 代表錯在 `emit`、`evidence` 或輸出分組 key
    pub matched: bool,
    /// 錯誤種類
    pub kind: RuleErrorKind,
}

/// batch 本身不合法，整次求值失敗。
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum EvalError {
    /// 沒有任何 record
    #[error("batch is empty")]
    EmptyBatch,
    /// record 的型別不一致
    #[error("record {index} is {actual}, expected {expected}")]
    MixedBatch {
        /// 第一筆型別不同的 record，從 0 開始
        index: usize,
        /// 第一筆 record 的型別
        expected: String,
        /// 該筆的型別
        actual: String,
    },
    /// 型別不是 schema 的 root type
    #[error("{0} is not a registered message type")]
    UnknownMessageType(String),
    /// 規則集裡沒有這個 id，只有 explain 會發生
    #[error("unknown rule {0}")]
    UnknownRule(String),
}

impl From<FunctionError> for RuleErrorKind {
    fn from(error: FunctionError) -> Self {
        match error {
            FunctionError::Failed(message) => Self::Function(message),
            FunctionError::Conversion(message) => Self::Conversion(message),
            FunctionError::Overflow => Self::Overflow,
            FunctionError::NonFinite => Self::NonFinite,
            FunctionError::StringLimit => Self::StringLimit,
            FunctionError::Argument { message, .. } => Self::Function(message),
        }
    }
}

impl From<RecordError> for RuleErrorKind {
    fn from(error: RecordError) -> Self {
        Self::Record(error.to_string())
    }
}

/// 終端機上的顯示寬度，中日韓文字與全形符號算兩格。
fn display_width(text: &str) -> usize {
    let wide = |c: char| {
        matches!(u32::from(c), 0x1100..=0x115F | 0x2E80..=0xA4CF | 0xAC00..=0xD7A3
            | 0xF900..=0xFAFF | 0xFE30..=0xFE6F | 0xFF00..=0xFF60 | 0xFFE0..=0xFFE6
            | 0x1F300..=0x1FAFF | 0x20000..=0x3FFFD)
    };
    text.chars().map(|c| if wide(c) { 2 } else { 1 }).sum()
}

/// 一次編譯得到的全部錯誤，至少一個。
#[derive(Clone, Debug)]
pub struct CompileErrors(Vec<CompileError>);

impl CompileErrors {
    pub(crate) fn new(errors: Vec<CompileError>) -> Self {
        Self(errors)
    }

    /// 依規則順序走訪。
    pub fn iter(&self) -> impl Iterator<Item = &CompileError> {
        self.0.iter()
    }
}

impl fmt::Display for CompileErrors {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, error) in self.0.iter().enumerate() {
            if index > 0 {
                writeln!(f)?;
            }
            error.render(f)?;
        }
        Ok(())
    }
}

impl std::error::Error for CompileErrors {}

#[cfg(test)]
mod tests {
    use super::*;

    fn render(source: &str, marked: &str, help: Option<&str>) -> String {
        let start = source.rfind(marked).unwrap();
        let mut diag = Diag::new(ErrorCode::E003, Span::new(start, start + marked.len()), "訊息");
        diag.help = help.map(ToOwned::to_owned);
        CompileErrors::new(vec![CompileError::new("r1", Section::When, source, diag)]).to_string()
    }

    #[test]
    fn single_line_with_help() {
        let text = render("last.amout > 1000", "amout", Some("你是否要找 `amount`？"));
        let expected = "\
error[E003]: 訊息
  規則 r1，when 第 1 行第 6 欄
  |
1 | last.amout > 1000
  |      ^^^^^
  = 建議：你是否要找 `amount`？
";
        assert_eq!(text, expected);
    }

    #[test]
    fn second_line_after_wide_characters() {
        let text = render("a &&\n\"中文\" == bad", "bad", None);
        let expected = "\
error[E003]: 訊息
  規則 r1，when 第 2 行第 9 欄
  |
2 | \"中文\" == bad
  |           ^^^
";
        assert_eq!(text, expected);
    }

    #[test]
    fn last_character_and_end_of_input() {
        assert!(render("a + b", "b", None).contains("1 | a + b\n  |     ^\n"));
        let at_end = Diag::new(ErrorCode::E001, Span::new(3, 3), "結尾");
        let error = CompileErrors::new(vec![CompileError::new("r", Section::When, "a +", at_end)]);
        assert!(error.to_string().contains("1 | a +\n  |    ^\n"));
    }

    #[test]
    fn errors_without_source() {
        let diag = Diag::new(ErrorCode::E012, Span::default(), "規則 id 重複");
        let error = CompileErrors::new(vec![CompileError::new("r1", Section::Rule, "", diag)]);
        assert_eq!(error.to_string(), "error[E012]: 規則 id 重複\n  規則 r1，rule\n");
    }
}
