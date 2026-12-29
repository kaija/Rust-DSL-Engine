//! 欄位不存在時的處理。
//!
//! 沒寫 `message` 的規則會套用到所有 root type，缺欄位讀成預設值。要知道預設值的
//! 型別，先對每個 root type 走訪一次並記下每個節點得到的型別，第二次走訪時再查。

use std::cell::RefCell;

use super::ir::Ty;
use crate::{
    error::{Diag, ErrorCode},
    schema::{MessageDef, Schema, suggest},
    syntax::ast::{Name, NodeId},
};

/// 一個運算式的每個節點，在各 root type 上得到的不同型別。
#[derive(Debug, Default)]
pub(crate) struct Observed(Vec<Vec<Ty>>);

impl Observed {
    pub(crate) fn new(node_count: usize) -> Self {
        Self(vec![Vec::new(); node_count])
    }
}

/// 遇到不存在的欄位時怎麼處理。
#[derive(Clone, Copy)]
pub(crate) enum Fields<'c> {
    /// 規則寫明了 `message`：缺欄位就是錯誤
    Strict,
    /// 第一輪：只記錄型別
    Observe(&'c RefCell<Observed>),
    /// 第二輪：依記錄決定預設值的型別
    Resolve(&'c RefCell<Observed>),
}

impl Fields<'_> {
    pub(super) fn observe(&self, id: NodeId, ty: &Ty) {
        if let Self::Observe(observed) = self {
            if ty.is_unknown() {
                return;
            }
            if let Some(types) = observed.borrow_mut().0.get_mut(id)
                && !types.contains(ty)
            {
                types.push(ty.clone());
            }
        }
    }

    /// 不存在的欄位應有的型別。`Ok(None)` 代表此輪不處理。
    pub(super) fn resolve(
        &self,
        schema: &Schema,
        id: NodeId,
        def: &MessageDef,
        is_root: bool,
        name: &Name,
    ) -> Result<Option<Ty>, Diag> {
        let own_fields = || def.fields().map(|field| &*field.name);
        match self {
            Self::Observe(_) => Ok(None),
            Self::Strict => {
                Err(unknown_field(def, name).suggest(suggest(&name.text, own_fields())))
            }
            Self::Resolve(observed) => {
                let observed = observed.borrow();
                let types = observed.0.get(id).map_or(&[][..], Vec::as_slice);
                match types {
                    [ty] => Ok(Some(ty.clone())),
                    [] if is_root => {
                        let fields = schema
                            .roots()
                            .filter_map(|root| schema.message(root))
                            .flat_map(|root| root.fields())
                            .map(|field| &*field.name);
                        let message = format!("沒有任何 message type 有欄位 `{}`", name.text);
                        let diag = Diag::new(ErrorCode::E003, name.span, message);
                        Err(diag.suggest(suggest(&name.text, fields)))
                    }
                    [] => Err(unknown_field(def, name).suggest(suggest(&name.text, own_fields()))),
                    types => {
                        let types: Vec<_> = types.iter().map(ToString::to_string).collect();
                        let message = format!(
                            "欄位 `{}` 在不同 message type 的型別不同（{}），無法決定預設值",
                            name.text,
                            types.join("、")
                        );
                        Err(Diag::new(ErrorCode::E004, name.span, message)
                            .help("在規則寫明 `message`"))
                    }
                }
            }
        }
    }
}

fn unknown_field(def: &MessageDef, name: &Name) -> Diag {
    let message = format!("{} 沒有欄位 `{}`", def.full_name(), name.text);
    Diag::new(ErrorCode::E003, name.span, message)
}
