//! 確認測試用 schema 與輔助函數可用。

mod common;

use common::{audit, order, ping};

#[test]
fn fixtures_load() {
    let event = audit(r#"{"userId": "u-1", "type": "EXPORT", "score": 0}"#);
    assert_eq!(event.get_field_by_name("user_id").unwrap().as_str(), Some("u-1"));
    assert_eq!(event.get_field_by_name("type").unwrap().as_enum_number(), Some(3));
    assert!(event.has_field_by_name("score"));

    let order = order(r#"{"amount": 12.5, "items": [{"sku": "A", "qty": 2}]}"#);
    assert_eq!(order.get_field_by_name("amount").unwrap().as_f64(), Some(12.5));
    assert_eq!(order.get_field_by_name("items").unwrap().as_list().unwrap().len(), 1);

    let ping = ping(r#"{"host": "h"}"#);
    assert_eq!(ping.get_field_by_name("host").unwrap().as_str(), Some("h"));
}
