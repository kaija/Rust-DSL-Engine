//! 字串函數。

use std::borrow::Cow;

use regex::RegexBuilder;

use super::{
    CallCx, FunctionError, Signature,
    builtin::{Builtin, Constants, body, constant_text, function, invalid, mismatch, prepared},
};
use crate::{
    schema::Type,
    value::{ListRef, Value},
};

/// 單一 regex 編譯後的大小上限。
const REGEX_SIZE_LIMIT: usize = 1024 * 1024;

pub(super) fn all() -> Vec<Builtin> {
    vec![
        predicate("contains", |text, part| text.contains(part)),
        predicate("starts_with", |text, part| text.starts_with(part)),
        predicate("ends_with", |text, part| text.ends_with(part)),
        convert("lower", str::to_lowercase),
        convert("upper", str::to_uppercase),
        function(Signature::new("trim").overload([Type::String], Type::String), |_, args| {
            let [Value::Str(text)] = args else { return Err(mismatch()) };
            Ok(Value::Str(cut(text, str::trim)))
        }),
        replace(),
        split(),
        substring(),
        concat(),
        matches(),
    ]
}

fn predicate(name: &str, test: fn(&str, &str) -> bool) -> Builtin {
    let signature = Signature::new(name).overload([Type::String, Type::String], Type::Bool);
    function(signature, move |_, args| match args {
        [Value::Str(text), Value::Str(part)] => Ok(Value::Bool(test(text, part))),
        _ => Err(mismatch()),
    })
}

fn convert(name: &str, convert: fn(&str) -> String) -> Builtin {
    let signature = Signature::new(name).overload([Type::String], Type::String);
    function(signature, move |_, args| match args {
        [Value::Str(text)] => Ok(Value::Str(convert(text).into())),
        _ => Err(mismatch()),
    })
}

/// 取一段子字串；原本是借用的就不複製。
fn cut<'a>(text: &Cow<'a, str>, range: impl Fn(&str) -> &str) -> Cow<'a, str> {
    match text {
        Cow::Borrowed(text) => Cow::Borrowed(range(text)),
        Cow::Owned(text) => Cow::Owned(range(text).to_owned()),
    }
}

/// 常數參數是空字串時，在編譯期就回報。
fn reject_empty(consts: Constants<'_>, index: usize, label: &str) -> Result<(), FunctionError> {
    match consts.get(index) {
        Some(Some(Value::Str(text))) if text.is_empty() => {
            Err(invalid(index, format!("{label}不可以是空字串")))
        }
        _ => Ok(()),
    }
}

/// 結果的長度要在配置記憶體之前檢查。
fn check_length(cx: &CallCx<'_>, length: usize) -> Result<(), FunctionError> {
    if length > cx.max_string_len { Err(FunctionError::StringLimit) } else { Ok(()) }
}

fn replace() -> Builtin {
    let signature = Signature::new("replace")
        .overload([Type::String, Type::String, Type::String], Type::String);
    prepared(signature, |consts| {
        reject_empty(consts, 1, "要取代的字串")?;
        Ok(body(|cx, args| {
            let [Value::Str(text), Value::Str(from), Value::Str(to)] = args else {
                return Err(mismatch());
            };
            if from.is_empty() {
                return Err(FunctionError::Failed("text to replace is empty".into()));
            }
            let count = text.matches(&**from).count();
            let kept = text.len() - count * from.len();
            check_length(cx, count.saturating_mul(to.len()).saturating_add(kept))?;
            Ok(Value::Str(text.replace(&**from, to).into()))
        }))
    })
}

fn split() -> Builtin {
    let signature =
        Signature::new("split").overload([Type::String, Type::String], Type::list(Type::String));
    prepared(signature, |consts| {
        reject_empty(consts, 1, "分隔字串")?;
        Ok(body(|_, args| {
            let [Value::Str(text), Value::Str(separator)] = args else { return Err(mismatch()) };
            if separator.is_empty() {
                return Err(FunctionError::Failed("separator is empty".into()));
            }
            let parts: Vec<_> = match text {
                Cow::Borrowed(text) => {
                    text.split(&**separator).map(|part| Value::Str(Cow::Borrowed(part))).collect()
                }
                Cow::Owned(text) => text
                    .split(&**separator)
                    .map(|part| Value::Str(Cow::Owned(part.to_owned())))
                    .collect(),
            };
            Ok(Value::List(ListRef::from_values(parts)))
        }))
    })
}

fn substring() -> Builtin {
    let signature = Signature::new("substring")
        .overload([Type::String, Type::Int], Type::String)
        .overload([Type::String, Type::Int, Type::Int], Type::String);
    function(signature, |_, args| {
        let (text, start, length) = match args {
            [Value::Str(text), Value::Int(start)] => (text, *start, None),
            [Value::Str(text), Value::Int(start), Value::Int(length)] => {
                (text, *start, Some(*length))
            }
            _ => return Err(mismatch()),
        };
        Ok(Value::Str(cut(text, |text| {
            let start = if start < 0 {
                let total = i64::try_from(text.chars().count()).unwrap_or(i64::MAX);
                start.saturating_add(total)
            } else {
                start
            };
            let rest = &text[char_offset(text, start)..];
            length.map_or(rest, |length| &rest[..char_offset(rest, length)])
        })))
    })
}

/// 第 `count` 個字元的位元組位置；負數為開頭，超出範圍為結尾。
fn char_offset(text: &str, count: i64) -> usize {
    let index = usize::try_from(count.max(0)).unwrap_or(usize::MAX);
    text.char_indices().nth(index).map_or(text.len(), |(offset, _)| offset)
}

fn concat() -> Builtin {
    let signature =
        Signature::new("concat").variadic([Type::String, Type::String], Type::String, Type::String);
    function(signature, |cx, args| {
        let parts: Option<Vec<&str>> = args
            .iter()
            .map(|arg| if let Value::Str(text) = arg { Some(&**text) } else { None })
            .collect();
        let parts = parts.ok_or_else(mismatch)?;
        check_length(cx, parts.iter().fold(0, |sum, part| part.len().saturating_add(sum)))?;
        Ok(Value::Str(parts.concat().into()))
    })
}

fn matches() -> Builtin {
    let signature = Signature::new("matches").overload([Type::String, Type::String], Type::Bool);
    prepared(signature, |consts| {
        let pattern = constant_text(consts, 1, "pattern ")?;
        let regex = RegexBuilder::new(&pattern)
            .size_limit(REGEX_SIZE_LIMIT)
            .build()
            .map_err(|error| invalid(1, describe(&error)))?;
        Ok(body(move |_, args| match args {
            [Value::Str(text), _] => Ok(Value::Bool(regex.is_match(text))),
            _ => Err(mismatch()),
        }))
    })
}

fn describe(error: &regex::Error) -> String {
    match error {
        regex::Error::CompiledTooBig(_) => "regex 編譯後超過 1 MiB".into(),
        // 語法錯誤的訊息有好幾行，最後一行才是原因
        error => {
            let text = error.to_string();
            let reason = text.lines().last().unwrap_or_default().trim_start_matches("error: ");
            format!("regex 語法錯誤，{reason}")
        }
    }
}
