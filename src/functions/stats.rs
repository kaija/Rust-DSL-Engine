//! 分級函數。

use super::{
    FunctionError, Signature,
    builtin::{Builtin, Constants, body, invalid, mismatch, prepared},
};
use crate::{schema::Type, value::Value};

pub(super) fn all() -> Vec<Builtin> {
    vec![bucket()]
}

/// 常數 list 的每個元素。
fn constant_list<T>(
    consts: Constants<'_>,
    index: usize,
    label: &str,
    read: fn(&Value<'_>) -> Option<T>,
) -> Result<Vec<T>, FunctionError> {
    let Some(Some(Value::List(items))) = consts.get(index) else {
        return Err(invalid(index, format!("{label}要是常數")));
    };
    items.iter().map(|item| item.ok().as_ref().and_then(read).ok_or_else(mismatch)).collect()
}

fn bucket() -> Builtin {
    let params = [Type::Float, Type::list(Type::Float), Type::list(Type::String)];
    prepared(Signature::new("bucket").overload(params, Type::String), |consts| {
        let bounds = constant_list(consts, 1, "邊界", |item| match item {
            Value::Float(bound) => Some(*bound),
            _ => None,
        })?;
        let labels = constant_list(consts, 2, "標籤", |item| match item {
            Value::Str(label) => Some(label.clone().into_owned()),
            _ => None,
        })?;
        if bounds.windows(2).any(|pair| pair[0] >= pair[1]) {
            return Err(invalid(1, "邊界要由小到大，而且不可以重複"));
        }
        if labels.len() != bounds.len() + 1 {
            let expected = bounds.len() + 1;
            let message =
                format!("標籤要比邊界多一個，應該有 {expected} 個，這裡有 {} 個", labels.len());
            return Err(invalid(2, message));
        }
        Ok(body(move |_, args| {
            let Some(Value::Float(value)) = args.first() else { return Err(mismatch()) };
            if value.is_nan() {
                return Err(FunctionError::Failed("value is not a number".into()));
            }
            // 邊界值屬於右側區間
            let index = bounds.partition_point(|bound| bound <= value);
            let label = labels.get(index).ok_or_else(mismatch)?;
            Ok(Value::Str(label.clone().into()))
        }))
    })
}
