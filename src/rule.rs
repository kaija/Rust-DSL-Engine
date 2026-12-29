//! 規則的資料格式。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// 一條規則的定義。寫法見 `docs/LANGUAGE.md`。
///
/// 通常由 JSON、YAML 等 serde 格式讀取，不認得的欄位會是錯誤：
///
/// ```
/// use protorule::Rule;
///
/// let rule: Rule = serde_json::from_str(
///     r#"{
///         "id": "big-order",
///         "message": "shop.Order",
///         "let": { "average": "prev.avg(p, p.amount)" },
///         "when": "last.amount > average * 3",
///         "emit": { "average": "average" }
///     }"#,
/// )?;
/// assert_eq!(rule.message.0, ["shop.Order"]);
/// # Ok::<(), serde_json::Error>(())
/// ```
///
/// 在程式裡建立時，沒用到的欄位用 `..Rule::default()` 填，之後增加欄位才不會編譯失敗：
///
/// ```
/// use protorule::Rule;
///
/// let rule = Rule {
///     id: "big-order".into(),
///     when: "last.amount > 1000".into(),
///     ..Rule::default()
/// };
/// ```
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    /// 同一份規則集內唯一
    pub id: String,
    /// 給人看的說明
    #[serde(default)]
    pub description: String,
    /// 原樣帶到結果
    #[serde(default)]
    pub tags: Vec<String>,
    /// 適用的 message type；空的代表所有 root type
    #[serde(default)]
    pub message: OneOrMany,
    /// 分組的 key；空的代表整批一組
    #[serde(default)]
    pub group_by: OneOrMany,
    /// 共用定義，可以在 `when`、`emit`、`evidence` 與其他定義裡使用，不看書寫順序
    #[serde(default, rename = "let")]
    pub definitions: BTreeMap<String, String>,
    /// 命中條件
    pub when: String,
    /// 命中時計算的值，可以互相引用
    #[serde(default)]
    pub emit: BTreeMap<String, String>,
    /// 命中時回報的 record，預設是最後一筆
    #[serde(default)]
    pub evidence: Option<String>,
}

/// 單一字串或字串陣列。
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(from = "OneOrManyRepr", into = "Vec<String>")]
pub struct OneOrMany(pub Vec<String>);

#[derive(Deserialize)]
#[serde(untagged)]
enum OneOrManyRepr {
    One(String),
    Many(Vec<String>),
}

impl From<OneOrManyRepr> for OneOrMany {
    fn from(repr: OneOrManyRepr) -> Self {
        match repr {
            OneOrManyRepr::One(item) => Self(vec![item]),
            OneOrManyRepr::Many(items) => Self(items),
        }
    }
}

impl From<OneOrMany> for Vec<String> {
    fn from(value: OneOrMany) -> Self {
        value.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn definitions_are_called_let() {
        let json = r#"{"id": "r", "let": {"n": "prev.count()"}, "when": "n > 3"}"#;
        let rule: Rule = serde_json::from_str(json).unwrap();
        assert_eq!(rule.definitions["n"], "prev.count()");
        assert!(serde_json::to_string(&rule).unwrap().contains("\"let\":{\"n\""));
    }

    #[test]
    fn json_forms() {
        let parse = |json: &str| serde_json::from_str::<Rule>(json);
        let rule =
            parse(r#"{"id": "r", "when": "true", "message": "a.B", "group_by": ["x", "y"]}"#);
        let rule = rule.unwrap();
        assert_eq!(rule.message.0, ["a.B"]);
        assert_eq!(rule.group_by.0, ["x", "y"]);
        assert_eq!(rule, parse(&serde_json::to_string(&rule).unwrap()).unwrap());

        assert!(parse(r#"{"id": "r", "when": "true", "wehn": "x"}"#).is_err());
        assert!(parse(r#"{"id": "r"}"#).is_err());
    }
}
