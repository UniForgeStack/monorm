//! The one place that turns a model name written in a schema into the model identity.
//!
//! The identity is `label.Name`: the label of the app that declares the model, a dot and the model name.
//! A model with no app (a derived model) has its plain name as identity.
//! The compiler resolves every written name here, before any pass runs, so a pass and the runtime never resolve a name.

use std::collections::{BTreeMap, BTreeSet};

use schema_syntax::{EnumDecl, ModelDecl};

/// The identity of the model `name` that the app `app` owns.
pub fn identity(app: &str, name: &str) -> String {
    crate::ir::model_identity(app, name)
}

/// The identity of a declaration.
pub(crate) trait Identity {
    /// `label.Name`, the key of the declaration in the lowering.
    fn identity(&self) -> String;
}

impl Identity for ModelDecl {
    fn identity(&self) -> String { identity(&self.app, &self.name) }
}

impl Identity for EnumDecl {
    fn identity(&self) -> String { identity(&self.app, &self.name) }
}

/// The names that each app declares, for one kind of name (models, enums and types, or unions).
#[derive(Debug, Default, Clone)]
pub struct Scope {
    apps: BTreeMap<String, BTreeSet<String>>,
    kind: &'static str,
}

impl Scope {
    pub fn new<'a>(declared: impl IntoIterator<Item = (&'a str, &'a str)>) -> Self {
        Self::of_kind("model", declared)
    }

    /// A scope of `kind` (`model`, `enum or type`, or `union`), the word that an error names.
    pub fn of_kind<'a>(kind: &'static str, declared: impl IntoIterator<Item = (&'a str, &'a str)>) -> Self {
        let mut scope = Self { kind, ..Self::default() };
        for (app, name) in declared {
            scope.apps.entry(app.to_owned()).or_default().insert(name.to_owned());
        }
        scope
    }

    /// `Some(identity)` when `written` names a declared name as `writer_app` sees it, `None` when it names nothing declared.
    /// A plain name finds the name of the own app first, then the one other app that declares it.
    /// An error: a plain name that two other apps declare, or a qualified `label.Name` that names no app or no name.
    pub fn find(&self, writer_app: &str, written: &str) -> Result<Option<String>, String> {
        if let Some((label, name)) = written.split_once('.') {
            if name.contains('.') {
                return Err(format!("{written}: a name is `Name` or `label.Name`, with one `.`"));
            }
            let Some(names) = self.apps.get(label) else {
                return Err(format!("unknown app `{label}` in {written}; is it in [apps]?"));
            };
            return if names.contains(name) { Ok(Some(identity(label, name))) } else { Err(format!("unknown {} {name} in app `{label}`", self.kind)) };
        }
        if self.apps.get(writer_app).is_some_and(|names| names.contains(written)) {
            return Ok(Some(identity(writer_app, written)));
        }
        let others: Vec<String> = self.apps.iter().filter(|(label, names)| label.as_str() != writer_app && names.contains(written)).map(|(label, _)| identity(label, written)).collect();
        match others.as_slice() {
            [] => Ok(None),
            [one] => Ok(Some(one.clone())),
            [first, rest @ ..] => Err(format!("{written} is ambiguous: write {} or {}", first, rest.join(" or "))),
        }
    }

    /// [`Scope::find`] where an unknown name is an error.
    pub fn resolve(&self, writer_app: &str, written: &str) -> Result<String, String> {
        self.find(writer_app, written)?.ok_or_else(|| self.unknown(written))
    }

    /// The message for a plain name that nothing declares.
    pub fn unknown(&self, written: &str) -> String { format!("unknown {} {written}; is its app in [apps]?", self.kind) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scope() -> Scope { Scope::new([("orders", "Order"), ("orders", "Line"), ("sales", "Order"), ("auth", "User"), ("shop", "Cart")]) }

    #[test]
    fn a_plain_name_finds_the_own_app_first_then_the_one_other_app() {
        assert_eq!(scope().resolve("orders", "Order").unwrap(), "orders.Order");
        assert_eq!(scope().resolve("shop", "User").unwrap(), "auth.User");
        assert_eq!(scope().resolve("auth", "Cart").unwrap(), "shop.Cart");
    }

    #[test]
    fn two_other_apps_make_a_plain_name_ambiguous_and_the_error_names_both() {
        assert_eq!(scope().resolve("shop", "Order").unwrap_err(), "Order is ambiguous: write orders.Order or sales.Order");
    }

    #[test]
    fn a_qualified_name_may_name_the_own_app_and_checks_both_parts() {
        let s = scope();
        assert_eq!(s.resolve("orders", "orders.Order").unwrap(), "orders.Order");
        assert_eq!(s.resolve("shop", "sales.Order").unwrap(), "sales.Order");
        assert_eq!(s.resolve("shop", "nope.Order").unwrap_err(), "unknown app `nope` in nope.Order; is it in [apps]?");
        assert_eq!(s.resolve("shop", "orders.Nope").unwrap_err(), "unknown model Nope in app `orders`");
        assert!(s.resolve("shop", "a.b.C").unwrap_err().contains("one `.`"));
    }

    #[test]
    fn an_unknown_plain_name_hints_at_the_app_list() {
        assert_eq!(scope().resolve("orders", "Nope").unwrap_err(), "unknown model Nope; is its app in [apps]?");
        assert_eq!(scope().find("orders", "Nope").unwrap(), None);
    }

    #[test]
    fn a_model_with_no_app_has_its_plain_name_as_identity() {
        assert_eq!(identity("", "Order"), "Order");
    }
}
