//! 公開的執行介面：編譯好的規則集，以及可以熱更新的引擎。

use std::{
    collections::{BTreeMap, HashMap},
    fmt,
    sync::{Arc, Mutex, PoisonError},
};

use arc_swap::ArcSwap;
use jiff::{Timestamp, tz::TimeZone};

use crate::{
    check::rule::{CompiledRule, compile_rules},
    env::Env,
    error::{CompileErrors, EvalError, RuleError},
    eval::{
        Input,
        explain::{Explanation, explain_rule},
        rule::{Hit, eval_rule},
    },
    record::Record,
    rule::Rule,
    schema::Schema,
};

/// 一次求值的選項。
///
/// ```
/// use protorule::EvalOptions;
///
/// // 重播歷史資料時固定 now()；日期函數預設使用台北時區
/// let options =
///     EvalOptions::new().now("2026-03-01T12:00:00Z".parse()?).tz_name("Asia/Taipei")?;
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone, Debug)]
pub struct EvalOptions {
    now: Option<Timestamp>,
    tz: TimeZone,
}

/// 找不到時區。
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("unknown time zone {0:?}")]
pub struct UnknownTimeZone(String);

impl Default for EvalOptions {
    fn default() -> Self {
        Self { now: None, tz: TimeZone::UTC }
    }
}

impl EvalOptions {
    /// 使用目前時間與 UTC。
    pub fn new() -> Self {
        Self::default()
    }

    /// 固定 `now()` 的值，用於測試或重播歷史資料。
    pub fn now(mut self, now: Timestamp) -> Self {
        self.now = Some(now);
        self
    }

    /// 日期函數沒寫時區時使用的時區。
    pub fn tz(mut self, tz: TimeZone) -> Self {
        self.tz = tz;
        self
    }

    /// 以名稱指定時區，例如 `Asia/Taipei`。
    pub fn tz_name(self, name: &str) -> Result<Self, UnknownTimeZone> {
        let tz = TimeZone::get(name).map_err(|_| UnknownTimeZone(name.to_owned()))?;
        Ok(self.tz(tz))
    }
}

/// 一次求值的結果，命中與錯誤都依規則順序排列。
#[derive(Clone, Debug, serde::Serialize)]
#[non_exhaustive]
pub struct EvalResult {
    /// 使用的規則集版本
    pub version: u64,
    /// 命中的規則
    pub hits: Vec<Hit>,
    /// 求值失敗的規則；不影響其他規則
    pub errors: Vec<RuleError>,
}

/// 規則集的內容摘要，用來確認每條規則實際套用到哪些型別。
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
#[non_exhaustive]
pub struct ReloadReport {
    /// 規則集版本
    pub version: u64,
    /// 每條規則一項，依規則順序
    pub rules: Vec<RuleReport>,
}

/// 一條規則的摘要。
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
#[non_exhaustive]
pub struct RuleReport {
    /// 規則 id
    pub rule_id: String,
    /// 適用的型別，以及該型別上讀成預設值的缺欄位
    pub applies_to: BTreeMap<String, Vec<String>>,
}

/// 編譯好的一份規則，內容不會再改變。
///
/// 由 [`Engine::snapshot`] 或 [`Env::compile`] 取得。解碼和求值用同一份，就不會受到
/// 同時發生的 reload 影響。
pub struct RuleSet {
    pub(crate) env: Env,
    /// 每個 root type 都有一項，沒有規則的是空的
    by_type: HashMap<Arc<str>, Vec<CompiledRule>>,
    report: ReloadReport,
}

impl Env {
    /// 編譯規則但不啟用，適合在 CI 檢查規則。版本固定為 0。
    ///
    /// 任何一條規則有錯就全部失敗，並一次列出所有錯誤。
    pub fn compile(&self, rules: Vec<Rule>) -> Result<RuleSet, CompileErrors> {
        RuleSet::compile(self.clone(), &rules, 0)
    }
}

impl RuleSet {
    fn compile(env: Env, rules: &[Rule], version: u64) -> Result<Self, CompileErrors> {
        let mut by_type: HashMap<Arc<str>, Vec<CompiledRule>> =
            env.schema.roots().map(|root| (root.into(), Vec::new())).collect();
        let mut reports: Vec<RuleReport> = Vec::new();
        // 同一條規則的各個型別相鄰
        for rule in compile_rules(&env, rules)? {
            let applies = (rule.message.to_string(), rule.missing.clone());
            match reports.last_mut() {
                Some(report) if *report.rule_id == *rule.id => {
                    report.applies_to.extend([applies]);
                }
                _ => reports.push(RuleReport {
                    rule_id: rule.id.to_string(),
                    applies_to: BTreeMap::from([applies]),
                }),
            }
            by_type.entry(rule.message.clone()).or_default().push(rule);
        }
        Ok(Self { env, by_type, report: ReloadReport { version, rules: reports } })
    }

    /// 版本；[`Engine`] 啟用的從 1 開始遞增，[`Env::compile`] 產生的是 0。
    pub fn version(&self) -> u64 {
        self.report.version
    }

    /// 每條規則適用的型別與缺欄位。
    pub fn report(&self) -> &ReloadReport {
        &self.report
    }

    /// 對一批同型別的 record 執行所有適用的規則，最後一筆是 `last`。
    ///
    /// 單一規則求值失敗會放在 [`EvalResult::errors`]；只有 batch 本身不合法才回傳 `Err`。
    pub fn eval<R: Record>(
        &self,
        batch: &[R],
        options: &EvalOptions,
    ) -> Result<EvalResult, EvalError> {
        let batch = as_records(batch);
        let rules = self.rules_for(&batch)?;
        let input = self.input(&batch, options);
        let mut result =
            EvalResult { version: self.version(), hits: Vec::new(), errors: Vec::new() };
        for rule in rules {
            match eval_rule(rule, input) {
                Ok(hit) => result.hits.extend(hit),
                Err(error) => result.errors.push(*error),
            }
        }
        Ok(result)
    }

    /// 對一條規則求值，並記錄每個運算式的結果，用來說明為什麼命中或沒命中。
    ///
    /// 結論與 [`RuleSet::eval`] 相同，但慢很多，只適合用來除錯。規則不適用於這個型別時
    /// 結論是 `Miss`，而且沒有任何段落。
    pub fn explain<R: Record>(
        &self,
        rule_id: &str,
        batch: &[R],
        options: &EvalOptions,
    ) -> Result<Explanation, EvalError> {
        let batch = as_records(batch);
        let rules = self.rules_for(&batch)?;
        if let Some(rule) = rules.iter().find(|rule| *rule.id == *rule_id) {
            return Ok(explain_rule(rule, self.input(&batch, options), &self.env.schema));
        }
        if self.report.rules.iter().any(|rule| rule.rule_id == rule_id) {
            return Ok(Explanation::not_applicable(rule_id));
        }
        Err(EvalError::UnknownRule(rule_id.to_owned()))
    }

    fn input<'a>(&'a self, batch: &'a [&'a dyn Record], options: &'a EvalOptions) -> Input<'a> {
        Input {
            batch,
            now: options.now.unwrap_or_else(Timestamp::now),
            tz: &options.tz,
            limits: &self.env.limits,
        }
    }

    /// 檢查 batch，並找出適用的規則。
    fn rules_for(&self, batch: &[&dyn Record]) -> Result<&[CompiledRule], EvalError> {
        let first = batch.first().ok_or(EvalError::EmptyBatch)?;
        let expected = first.type_name();
        if let Some(index) = batch.iter().position(|record| !record.is_type(&expected)) {
            return Err(EvalError::MixedBatch {
                index,
                expected: expected.into_owned(),
                actual: batch[index].type_name().into_owned(),
            });
        }
        match self.by_type.get(&*expected) {
            Some(rules) => Ok(rules),
            None => Err(EvalError::UnknownMessageType(expected.into_owned())),
        }
    }
}

fn as_records<R: Record>(batch: &[R]) -> Vec<&dyn Record> {
    batch.iter().map(|record| record as &dyn Record).collect()
}

impl fmt::Debug for RuleSet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RuleSet").field("report", &self.report).finish_non_exhaustive()
    }
}

/// 持有目前啟用的規則集，可以在求值的同時替換。
///
/// 所有方法都只需要 `&self`，通常以 `Arc<Engine>` 讓多個執行緒共用。
///
/// ```
/// # use std::borrow::Cow;
/// # use protorule::{FieldDef, Record, RecordError, Schema, Type, Value};
/// # struct Order(f64);
/// # impl Record for Order {
/// #     fn type_name(&self) -> Cow<'_, str> { "shop.Order".into() }
/// #     fn get<'a>(&'a self, _: &'a FieldDef) -> Result<Option<Value<'a>>, RecordError> {
/// #         Ok(Some(Value::Float(self.0)))
/// #     }
/// # }
/// # let schema = Schema::builder()
/// #     .message("shop.Order", vec![FieldDef::new("amount", 1, Type::Float)])
/// #     .root("shop.Order")
/// #     .build()?;
/// use protorule::{Engine, Env, EvalOptions, Rule};
///
/// let rule = |when: &str| Rule { id: "big".into(), when: when.into(), ..Rule::default() };
/// let env = Env::builder().schema(schema).build()?;
/// let engine = Engine::new(env, vec![rule("last.amount > 1000")])?;
/// let batch = [Order(800.0)];
/// let options = EvalOptions::new();
/// assert!(engine.eval(&batch, &options)?.hits.is_empty());
///
/// // 換成新的規則；寫錯時維持原本的版本
/// engine.reload(vec![rule("last.amount > 500")])?;
/// assert!(engine.reload(vec![rule("last.amout > 500")]).is_err());
/// let result = engine.eval(&batch, &options)?;
/// assert_eq!((result.version, result.hits.len()), (2, 1));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub struct Engine {
    current: ArcSwap<RuleSet>,
    /// 讓 reload 依序執行；求值不需要這個鎖
    reloading: Mutex<()>,
}

impl Engine {
    /// 編譯規則並啟用，版本為 1。
    pub fn new(env: Env, rules: Vec<Rule>) -> Result<Self, CompileErrors> {
        let rules = RuleSet::compile(env, &rules, 1)?;
        Ok(Self { current: ArcSwap::from_pointee(rules), reloading: Mutex::new(()) })
    }

    /// 以目前的規則集求值，見 [`RuleSet::eval`]。
    pub fn eval<R: Record>(
        &self,
        batch: &[R],
        options: &EvalOptions,
    ) -> Result<EvalResult, EvalError> {
        self.current.load().eval(batch, options)
    }

    /// 以目前的規則集說明一條規則，見 [`RuleSet::explain`]。
    pub fn explain<R: Record>(
        &self,
        rule_id: &str,
        batch: &[R],
        options: &EvalOptions,
    ) -> Result<Explanation, EvalError> {
        self.current.load().explain(rule_id, batch, options)
    }

    /// 目前的規則集。之後的 reload 不會影響已經取得的這一份。
    pub fn snapshot(&self) -> Arc<RuleSet> {
        self.current.load_full()
    }

    /// 換成新的規則。編譯失敗時，目前的規則集與版本都不變。
    ///
    /// 進行中的求值會用舊的規則集跑完。
    pub fn reload(&self, rules: Vec<Rule>) -> Result<ReloadReport, CompileErrors> {
        self.replace(|env| env, &rules)
    }

    /// 同時換成新的 schema 與規則，函數與資源上限沿用原本的。
    ///
    /// 之後的 [`Engine::reload`] 也會使用新的 schema。
    pub fn reload_with(
        &self,
        schema: Schema,
        rules: Vec<Rule>,
    ) -> Result<ReloadReport, CompileErrors> {
        self.replace(|env| Env { schema: Arc::new(schema), ..env }, &rules)
    }

    fn replace(
        &self,
        change: impl FnOnce(Env) -> Env,
        rules: &[Rule],
    ) -> Result<ReloadReport, CompileErrors> {
        // 鎖只用來排隊，沒有保護任何資料，前一次 panic 不影響之後的 reload
        let _guard = self.reloading.lock().unwrap_or_else(PoisonError::into_inner);
        let current = self.snapshot();
        let env = change(current.env.clone());
        let next = RuleSet::compile(env, rules, current.version() + 1)?;
        let report = next.report.clone();
        self.current.store(Arc::new(next));
        Ok(report)
    }
}

impl fmt::Debug for Engine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Engine").field("current", &self.current.load()).finish_non_exhaustive()
    }
}
