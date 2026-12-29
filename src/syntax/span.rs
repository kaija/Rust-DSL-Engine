//! 原始碼位置。

use std::ops::Range;

/// 原始碼中的位元組範圍。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Span {
    pub(crate) start: usize,
    pub(crate) end: usize,
}

impl Span {
    pub(crate) fn new(start: usize, end: usize) -> Self {
        Self { start, end }
    }

    /// 涵蓋兩者的範圍。
    pub(crate) fn to(self, other: Self) -> Self {
        Self { start: self.start.min(other.start), end: self.end.max(other.end) }
    }

    pub(crate) fn range(self) -> Range<usize> {
        self.start..self.end
    }

    pub(crate) fn text(self, source: &str) -> &str {
        source.get(self.range()).unwrap_or_default()
    }
}

/// 位元組位置所在的行與欄，都從 1 開始，欄以字元計。
pub(crate) fn line_column(source: &str, offset: usize) -> (u32, u32) {
    let before = source.get(..offset).unwrap_or(source);
    let line = before.matches('\n').count() + 1;
    let column = before.rsplit('\n').next().unwrap_or_default().chars().count() + 1;
    (u32::try_from(line).unwrap_or(u32::MAX), u32::try_from(column).unwrap_or(u32::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_and_columns() {
        let source = "a &&\n  b == \"中文\" && c";
        assert_eq!(line_column(source, 0), (1, 1));
        assert_eq!(line_column(source, source.find('b').unwrap()), (2, 3));
        assert_eq!(line_column(source, source.rfind('c').unwrap()), (2, 16));
        assert_eq!(line_column(source, source.len()), (2, 17));
    }
}
