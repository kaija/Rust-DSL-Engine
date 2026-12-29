//! 執行使用者文件裡的規則與運算式，文件和實作不一致就會失敗。
//!
//! - `js` 區塊：每行是「運算式 // 結果」，以 `docs/LANGUAGE.md` 的範例資料求值
//! - `yaml` 區塊：完整的規則，必須能編譯。緊接著的區塊若是結果、錯誤訊息或 explain
//!   的輸出，也要和實際相同
#![allow(clippy::unwrap_used, clippy::panic)]

mod common;

use common::{audit, options, rules, schema};
use prost_reflect::DynamicMessage;
use protorule::{CompileErrors, Env, Rule, RuleSet};
use serde_json::{Value as Json, json};

const README: &str = include_str!("../README.md");
const LANGUAGE: &str = include_str!("../docs/LANGUAGE.md");
const MIGRATION: &str = include_str!("../docs/MIGRATION.md");

struct Block<'d> {
    language: &'d str,
    text: &'d str,
    line: usize,
}

fn blocks(document: &str) -> Vec<Block<'_>> {
    let mut blocks = Vec::new();
    let mut offset = 0;
    let mut open: Option<(&str, usize, usize)> = None;
    for (index, line) in document.split_inclusive('\n').enumerate() {
        let end = offset + line.len();
        if let Some(language) = line.strip_prefix("```") {
            open = match open {
                Some((language, start, line)) => {
                    blocks.push(Block { language, text: &document[start..offset], line });
                    None
                }
                None => Some((language.trim(), end, index + 2)),
            };
        }
        offset = end;
    }
    assert!(open.is_none(), "有沒結束的程式碼區塊");
    blocks
}

/// 語言手冊 §2 的範例資料，是第一個內容為陣列的 `json` 區塊。
fn sample() -> Vec<DynamicMessage> {
    let blocks = blocks(LANGUAGE);
    let mut arrays = blocks.iter().filter(|b| b.language == "json" && b.text.starts_with('['));
    let events: Vec<Json> = serde_json::from_str(arrays.next().unwrap().text).unwrap();
    events.iter().map(|event| audit(&event.to_string())).collect()
}

fn compile(rules: Vec<Rule>) -> Result<RuleSet, CompileErrors> {
    Env::builder().schema(schema()).build().unwrap().compile(rules)
}

/// 以範例資料求值一個運算式，錯誤也寫成文件裡的格式。
fn evaluate(source: &str) -> Result<Json, String> {
    let rule = json!([{ "id": "r", "message": "acme.AuditEvent", "when": "true", "emit": { "x": source } }]);
    let rules = compile(rules(rule)).map_err(|errors| {
        errors.iter().map(|error| format!("{:?}", error.code)).collect::<Vec<_>>().join("、")
    })?;
    let result = rules.eval(&sample(), &options()).unwrap();
    if let Some(error) = result.errors.first() {
        let kind = match serde_json::to_value(&error.kind).unwrap() {
            Json::Object(kind) => kind.keys().next().unwrap().clone(),
            kind => kind.as_str().unwrap().to_owned(),
        };
        return Err(format!("錯誤 {kind}"));
    }
    Ok(serde_json::to_value(&result.hits[0].emit["x"]).unwrap())
}

/// 「運算式 // 結果，說明」；回傳不一致時的說明。
fn check_expression(line: &str) -> Option<String> {
    let Some((source, comment)) = line.split_once(" // ") else {
        return Some("沒有寫結果".into());
    };
    let expected = comment.split('，').next().unwrap().trim();
    match evaluate(source.trim()) {
        Ok(actual) if serde_json::from_str::<Json>(expected).ok() == Some(actual.clone()) => None,
        Ok(actual) => Some(format!("得到 {actual}")),
        Err(error) if error == expected => None,
        Err(error) => Some(format!("得到 {error}")),
    }
}

fn check_rules(block: &Block<'_>, next: Option<&Block<'_>>) -> Option<String> {
    let parsed: Result<Vec<Rule>, _> = if block.text.starts_with("- ") {
        serde_yaml_ng::from_str(block.text)
    } else {
        serde_yaml_ng::from_str(block.text).map(|rule| vec![rule])
    };
    let parsed = match parsed {
        Ok(rules) => rules,
        Err(error) => return Some(format!("不是合法的規則：{error}")),
    };
    let id = parsed[0].id.clone();
    let shown = next.map_or("", |next| next.text);
    let compiled = match compile(parsed) {
        Ok(_) if shown.starts_with("error[") => return Some("應該要有編譯錯誤".into()),
        Ok(rules) => rules,
        Err(errors) if errors.to_string().trim() == shown.trim() => return None,
        Err(errors) => return Some(errors.to_string()),
    };
    if shown.starts_with(&format!("{id}: ")) {
        let actual = compiled.explain(&id, &sample(), &options()).unwrap().to_string();
        return (actual.trim() != shown.trim()).then_some(actual);
    }
    if shown.contains("\"rule_id\"") {
        let expected: Json = serde_json::from_str(shown).unwrap();
        let result = compiled.eval(&sample(), &options()).unwrap();
        let actual = serde_json::to_value(&result.hits).unwrap();
        return (actual != json!([expected])).then(|| format!("{actual:#}\n{:?}", result.errors));
    }
    None
}

#[track_caller]
fn check(name: &str, document: &str) {
    let blocks = blocks(document);
    let mut wrong = Vec::new();
    for (index, block) in blocks.iter().enumerate() {
        match block.language {
            "js" => {
                for (offset, line) in block.text.lines().enumerate() {
                    if let Some(message) = check_expression(line) {
                        wrong.push(format!("{name}:{} {line}\n  {message}", block.line + offset));
                    }
                }
            }
            "yaml" => {
                if let Some(message) = check_rules(block, blocks.get(index + 1)) {
                    wrong.push(format!("{name}:{} 的規則\n  {message}", block.line));
                }
            }
            "json" | "proto" | "text" | "toml" | "rust" | "bash" => {}
            other => wrong.push(format!("{name}:{} 不認得的區塊 `{other}`", block.line)),
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

#[test]
fn language() {
    check("docs/LANGUAGE.md", LANGUAGE);
}

#[test]
fn migration() {
    check("docs/MIGRATION.md", MIGRATION);
}

/// README 的 Rust 程式碼由 doctest 執行。
#[test]
fn readme() {
    check("README.md", README);
    let rules = blocks(README).into_iter().find(|block| block.language == "yaml").unwrap();
    assert_eq!(rules.text, include_str!("../examples/rules.yaml"));
}

/// 對照表右欄的每個運算式都要能編譯。結果可能是紀錄的清單，所以放在 `let`。
#[test]
fn migration_tables() {
    let mut count = 0;
    let mut is_table = false;
    for (index, line) in MIGRATION.lines().enumerate() {
        let line = line.replace("\\|", "¦");
        let cells: Vec<_> = line.split('|').map(str::trim).collect();
        is_table = cells.get(2) == Some(&"protorule") || (is_table && cells.len() > 2);
        if !is_table {
            continue;
        }
        for source in cells[2].split('`').skip(1).step_by(2) {
            let rule = json!([{ "id": "r", "message": "acme.AuditEvent", "when": "true",
                "let": { "x": source.replace('¦', "|") } }]);
            if let Err(errors) = compile(rules(rule)) {
                panic!("docs/MIGRATION.md:{}\n{errors}", index + 1);
            }
            count += 1;
        }
    }
    assert!(count > 40, "只找到 {count} 個運算式");
}

/// 設計文件附錄 A 列出的每個 filter-dsl 函數，遷移指南都要提到。
#[test]
fn migration_covers_every_function() {
    let design = include_str!("../docs/DESIGN.md");
    let (_, rest) = design.split_once("## 附錄 A").unwrap();
    let (appendix, _) = rest.split_once("## 附錄 B").unwrap();
    let names = |text: &str| -> std::collections::BTreeSet<String> {
        text.split(|c: char| !(c.is_ascii_uppercase() || c == '_'))
            .filter(|word| word.len() > 1)
            .map(ToOwned::to_owned)
            .collect()
    };
    let missing: Vec<_> = names(appendix).difference(&names(MIGRATION)).cloned().collect();
    assert!(missing.is_empty(), "{missing:?}");
}

/// 文件之間的連結，以及同一份文件內的標題連結。
#[test]
fn links() {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/");
    let changelog = include_str!("../CHANGELOG.md");
    let benchmark = include_str!("../docs/BENCHMARK.md");
    for (folder, document) in [
        ("", README),
        ("", changelog),
        ("docs/", LANGUAGE),
        ("docs/", MIGRATION),
        ("docs/", benchmark),
    ] {
        // GitHub 的規則：轉小寫、去掉標點、空白改成 `-`
        let anchor = |title: &str| -> String {
            title
                .trim()
                .to_lowercase()
                .chars()
                .filter(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'))
                .map(|c| if c == ' ' { '-' } else { c })
                .collect()
        };
        let headings: Vec<_> = document
            .lines()
            .filter(|line| line.starts_with('#'))
            .map(|line| anchor(line.trim_start_matches('#')))
            .collect();
        for link in document.split("](").skip(1).map(|rest| rest.split(')').next().unwrap()) {
            if let Some(heading) = link.strip_prefix('#') {
                assert!(headings.iter().any(|h| h == heading), "沒有標題 {link}：{headings:?}");
            } else if !link.starts_with("https://") {
                let file = link.split('#').next().unwrap();
                let path = std::path::Path::new(root).join(folder).join(file);
                assert!(path.exists(), "沒有檔案 {}", path.display());
            }
        }
    }
}
