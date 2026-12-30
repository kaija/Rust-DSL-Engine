//! 名稱到函數的對照表。

use std::{collections::HashMap, sync::Arc};

use super::{Aggregate, DynAggregate, Function, Overload, Signature, builtin};
use crate::{env::EnvError, schema::Type, syntax::is_free_identifier};

/// 集合方法，由檢查器與求值器直接處理。
pub(crate) const COLLECTION_METHODS: [&str; 15] = [
    "count", "any", "all", "filter", "map", "first", "last", "sum", "avg", "min", "max", "unique",
    "top", "tail", "busiest",
];

/// 需要泛型或接受 enum 的函數，由檢查器與求值器直接處理。
pub(crate) const SPECIAL_FORMS: [&str; 6] = ["has", "length", "int", "float", "string", "bool"];

pub(crate) enum Callable {
    Function(Arc<dyn Function>),
    Aggregate(Arc<dyn DynAggregate>),
}

pub(crate) struct Entry {
    pub(crate) overloads: Vec<Overload>,
    pub(crate) callable: Callable,
}

pub(crate) struct Registry {
    entries: HashMap<Arc<str>, Entry>,
}

impl Registry {
    pub(crate) fn with_builtins() -> Result<Self, EnvError> {
        let mut registry = Self { entries: HashMap::new() };
        for function in builtin::all() {
            registry.add_function(Arc::new(function))?;
        }
        Ok(registry)
    }

    pub(crate) fn get(&self, name: &str) -> Option<&Entry> {
        self.entries.get(name)
    }

    pub(crate) fn names(&self) -> impl Iterator<Item = &str> {
        self.entries.keys().map(AsRef::as_ref)
    }

    pub(crate) fn add_function(&mut self, function: Arc<dyn Function>) -> Result<(), EnvError> {
        let signature = function.signature();
        self.insert(signature, Callable::Function(function))
    }

    pub(crate) fn add_aggregate(
        &mut self,
        aggregate: Arc<dyn DynAggregate>,
    ) -> Result<(), EnvError> {
        let signature = aggregate.signature();
        let name = || signature.name.to_string();
        let mut extra_counts = Vec::new();
        for overload in &signature.overloads {
            let Some(extra) = overload.params.len().checked_sub(1) else {
                return Err(EnvError::MissingElement(name()));
            };
            if overload.rest.is_some() {
                return Err(EnvError::AmbiguousArity(name()));
            }
            extra_counts.push(extra);
        }
        // 相差 2 時無法分辨 `xs.f(a, b)` 是兩個額外參數還是 lambda
        if extra_counts.iter().any(|count| extra_counts.contains(&(count + 2))) {
            return Err(EnvError::AmbiguousArity(name()));
        }
        self.insert(signature, Callable::Aggregate(aggregate))
    }

    fn insert(&mut self, signature: Signature, callable: Callable) -> Result<(), EnvError> {
        let name = signature.name;
        if !is_free_identifier(&name) {
            return Err(EnvError::InvalidName(name.to_string()));
        }
        let taken = COLLECTION_METHODS.contains(&&*name) || SPECIAL_FORMS.contains(&&*name);
        if taken || self.entries.contains_key(&name) {
            return Err(EnvError::DuplicateFunction(name.to_string()));
        }
        if signature.overloads.is_empty() {
            return Err(EnvError::NoOverloads(name.to_string()));
        }
        for overload in &signature.overloads {
            let types = overload.params.iter().chain(&overload.rest).chain([&overload.ret]);
            if let Some(ty) = types.into_iter().find(|ty| !is_supported(ty)) {
                return Err(EnvError::UnsupportedType {
                    function: name.to_string(),
                    ty: ty.clone(),
                });
            }
        }
        self.entries.insert(name, Entry { overloads: signature.overloads, callable });
        Ok(())
    }
}

fn is_supported(ty: &Type) -> bool {
    match ty {
        Type::Enum(_) | Type::Message(_) | Type::Map(..) => false,
        Type::List(elem) => is_supported(elem),
        _ => true,
    }
}

/// 把 `Aggregate` 轉成可以存放的形式。
pub(crate) fn erase<A: Aggregate + 'static>(aggregate: A) -> Arc<dyn DynAggregate> {
    Arc::new(aggregate)
}
