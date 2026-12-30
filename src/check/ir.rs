//! 型別檢查後的中間表示。

use std::{fmt, sync::Arc};

use crate::{
    functions::{DynAggregate, Function},
    schema::{EnumDef, FieldDef, Schema, Type},
    syntax::{
        ast::{BinaryOp, NodeId},
        span::Span,
    },
    value::{ListRef, MessageRef, Value, default_value},
};

/// 檢查器內部的型別，比公開的 [`Type`] 多了 batch 的 record 與兩種暫時狀態。
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Ty {
    Bool,
    Int,
    UInt,
    Float,
    String,
    Bytes,
    Timestamp,
    Duration,
    Enum(Arc<str>),
    Message(Arc<str>),
    /// batch 的一筆，帶有輸入索引，只有它能當 evidence
    Record(Arc<str>),
    List(Arc<Ty>),
    Map(Arc<Ty>, Arc<Ty>),
    /// 空 list 常數的元素，型別要由使用位置決定
    Undetermined,
    /// 已經回報過錯誤，不再產生衍生錯誤
    Unknown,
}

impl From<&Type> for Ty {
    fn from(ty: &Type) -> Self {
        match ty {
            Type::Bool => Self::Bool,
            Type::Int => Self::Int,
            Type::UInt => Self::UInt,
            Type::Float => Self::Float,
            Type::String => Self::String,
            Type::Bytes => Self::Bytes,
            Type::Timestamp => Self::Timestamp,
            Type::Duration => Self::Duration,
            Type::Enum(name) => Self::Enum(name.clone()),
            Type::Message(name) => Self::Message(name.clone()),
            Type::List(elem) => Self::list(Self::from(&**elem)),
            Type::Map(key, value) => {
                Self::Map(Arc::new(Self::from(&**key)), Arc::new(Self::from(&**value)))
            }
        }
    }
}

impl fmt::Display for Ty {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bool => f.write_str("bool"),
            Self::Int => f.write_str("int"),
            Self::UInt => f.write_str("uint"),
            Self::Float => f.write_str("float"),
            Self::String => f.write_str("string"),
            Self::Bytes => f.write_str("bytes"),
            Self::Timestamp => f.write_str("timestamp"),
            Self::Duration => f.write_str("duration"),
            Self::Enum(name) | Self::Message(name) | Self::Record(name) => f.write_str(name),
            Self::List(elem) => write!(f, "list<{elem}>"),
            Self::Map(key, value) => write!(f, "map<{key}, {value}>"),
            Self::Undetermined | Self::Unknown => f.write_str("?"),
        }
    }
}

impl Ty {
    pub(crate) fn list(elem: Self) -> Self {
        Self::List(Arc::new(elem))
    }

    pub(crate) fn is_unknown(&self) -> bool {
        match self {
            Self::Unknown => true,
            Self::List(elem) => elem.is_unknown(),
            _ => false,
        }
    }

    pub(crate) fn is_numeric(&self) -> bool {
        matches!(self, Self::Int | Self::UInt | Self::Float)
    }

    pub(crate) fn is_scalar(&self) -> bool {
        !matches!(
            self,
            Self::Message(_)
                | Self::Record(_)
                | Self::List(_)
                | Self::Map(..)
                | Self::Undetermined
                | Self::Unknown
        )
    }

    /// 可以用 `<` 比較，也可以取 `min`、`max`。
    pub(crate) fn is_ordered(&self) -> bool {
        self.is_numeric() || matches!(self, Self::String | Self::Timestamp | Self::Duration)
    }

    /// 這個型別的預設值。
    pub(crate) fn default_value(&self, schema: &Schema) -> Value<'static> {
        match self {
            Self::Bool | Self::Undetermined | Self::Unknown => Value::Bool(false),
            Self::Int => Value::Int(0),
            Self::UInt => Value::UInt(0),
            Self::Float => Value::Float(0.0),
            Self::String => default_value(&Type::String, schema),
            Self::Bytes => default_value(&Type::Bytes, schema),
            Self::Timestamp => default_value(&Type::Timestamp, schema),
            Self::Duration => default_value(&Type::Duration, schema),
            Self::Enum(name) => default_value(&Type::Enum(name.clone()), schema),
            Self::Message(_) | Self::Record(_) => Value::Message(MessageRef::empty()),
            Self::List(_) => Value::List(ListRef::from_values(Vec::new())),
            Self::Map(..) => default_value(&Type::map(Type::Bool, Type::Bool), schema),
        }
    }

    /// 值或 list 元素所屬的 enum，輸出成名稱時使用。
    pub(crate) fn enumeration<'s>(&self, schema: &'s Schema) -> Option<&'s Arc<EnumDef>> {
        match self {
            Self::Enum(name) => schema.enumeration(name),
            Self::List(elem) => elem.enumeration(schema),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Node {
    /// 來源 AST 節點；檢查器補上的節點沿用被包住節點的編號
    pub(crate) id: NodeId,
    pub(crate) span: Span,
    pub(crate) ty: Ty,
    pub(crate) kind: Kind,
}

#[derive(Clone, Debug)]
pub(crate) enum Kind {
    Const(Value<'static>),
    /// 這個 message type 沒有的欄位，讀成預設值
    Missing(Value<'static>),
    Last,
    Prev,
    Records,
    /// `group_by` 裡的當前這筆
    Msg,
    /// lambda 參數，由外到內編號
    Local(usize),
    /// `let` 的定義，第一次用到時才求值
    Let(usize),
    /// 已算出的 emit 項目
    Emit(usize),
    Field {
        base: Box<Node>,
        field: Arc<FieldDef>,
        default: Value<'static>,
    },
    Index {
        base: Box<Node>,
        index: Box<Node>,
        default: Value<'static>,
    },
    Entry {
        base: Box<Node>,
        key: Box<Node>,
        default: Value<'static>,
    },
    /// 內層一定是 `Field`、`Index`、`Entry` 或 `Missing`
    Has(Box<Node>),
    ToFloat(Box<Node>),
    Not(Box<Node>),
    Negate(Box<Node>),
    And(Vec<Node>),
    Or(Vec<Node>),
    /// 算術、比較與 `in`；兩側型別已轉換完成
    Binary(BinaryOp, Box<Node>, Box<Node>),
    Conditional(Box<Node>, Box<Node>, Box<Node>),
    List(Vec<Node>),
    Call {
        function: Opaque<dyn Function>,
        args: Vec<Node>,
        ret: Type,
    },
    Collect(Box<Collect>),
    Convert(Conversion, Box<Node>),
    /// enum 轉成名稱
    EnumName(Arc<EnumDef>, Box<Node>),
    Length(Box<Node>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Conversion {
    Int,
    Float,
    String,
    Bool,
}

/// 集合運算。
#[derive(Clone, Debug)]
pub(crate) struct Collect {
    pub(crate) op: CollectOp,
    pub(crate) receiver: Node,
    pub(crate) lambda: Option<Lambda>,
    pub(crate) extra: Vec<Node>,
    /// 空集合時的結果，用於 `first`、`last`、`min`、`max`、`avg`、`sum`
    pub(crate) default: Value<'static>,
}

#[derive(Clone, Debug)]
pub(crate) struct Lambda {
    /// 參數名稱；檢查器為了轉型而補上的沒有
    pub(crate) param: Option<Arc<str>>,
    /// 元素型別
    pub(crate) elem: Ty,
    pub(crate) slot: usize,
    pub(crate) body: Node,
}

#[derive(Clone, Debug)]
pub(crate) enum CollectOp {
    Count,
    Any,
    All,
    Filter,
    Map,
    First,
    Last,
    Sum,
    Avg,
    Min,
    Max,
    Unique,
    Top,
    Tail,
    Busiest,
    Custom { aggregate: Opaque<dyn DynAggregate>, ret: Type },
}

/// 函數物件沒有 `Debug`，包一層讓 IR 可以列印。
pub(crate) struct Opaque<T: ?Sized>(pub(crate) Arc<T>);

impl<T: ?Sized> Clone for Opaque<T> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<T: ?Sized> fmt::Debug for Opaque<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("(function)")
    }
}

impl Node {
    /// 常數的值；元素全是常數的 list 也算。
    pub(crate) fn constant(&self) -> Option<Value<'static>> {
        match &self.kind {
            Kind::Const(value) => Some(value.clone()),
            Kind::List(items) => {
                let items: Option<Vec<_>> = items.iter().map(Self::constant).collect();
                Some(Value::List(ListRef::from_values(items?)))
            }
            _ => None,
        }
    }

    /// 把常數搬到另一個位置，如同直接寫在那裡；不是常數時為 `None`。
    pub(crate) fn constant_at(&self, id: NodeId, span: Span) -> Option<Self> {
        let kind = match &self.kind {
            Kind::Const(value) => Kind::Const(value.clone()),
            Kind::List(items) => {
                let items: Option<_> =
                    items.iter().map(|item| item.constant_at(id, span)).collect();
                Kind::List(items?)
            }
            _ => return None,
        };
        Some(Self { id, span, ty: self.ty.clone(), kind })
    }

    /// 常數 list 先算好，求值時不必重建。
    pub(crate) fn fold(self) -> Self {
        match self.constant() {
            Some(value) => Self { kind: Kind::Const(value), ..self },
            None => self,
        }
    }
}
