//! What each host needs to build a [`Tree`] from its own objects and to read a checked [`Value`].

use std::cell::Cell;

use bigdecimal::BigDecimal;

use crate::{Code, Discriminator, Extra, Field, Issue, Mode, PathPart, Schema, Tree, TypeId, TypeKind, Value, MAX_VALUES};

/// The count of values that the walk of a host object can still visit. A child that two parts share counts for each of them.
pub struct Budget(Cell<usize>);

impl Default for Budget {
    fn default() -> Self {
        Budget(Cell::new(MAX_VALUES))
    }
}

impl Budget {
    /// Take the parts of one object or list, before the walk visits them.
    pub fn take(&self, count: usize) -> Result<(), Issue> {
        self.0.set(self.0.get().checked_sub(count).ok_or_else(Issue::size)?);
        Ok(())
    }
}

/// Why a host has no result: issues of the value, or an error `E` of the host itself.
pub enum Fail<E> {
    Issues(Vec<Issue>),
    Host(E),
}

impl<E> Fail<E> {
    /// Put the place of a part in front of the path of each issue.
    pub fn at(mut self, part: impl FnOnce() -> PathPart) -> Self {
        if let Fail::Issues(issues) = &mut self {
            let part = part();
            issues.iter_mut().for_each(|issue| issue.path.insert(0, part.clone()));
        }
        self
    }

    /// [`Fail::at`] for an extra key that the walk of a host object finds. A limit is on the whole value, and has no place.
    pub fn at_extra(self, part: impl FnOnce() -> PathPart) -> Self {
        match &self {
            Fail::Issues(issues) if issues.iter().all(|issue| issue.code == Code::Extra) => self.at(part),
            _ => self,
        }
    }
}

impl<E: std::error::Error> From<E> for Fail<E> {
    fn from(e: E) -> Self {
        Fail::Host(e)
    }
}

impl<E> From<Issue> for Fail<E> {
    fn from(issue: Issue) -> Self {
        Fail::Issues(vec![issue])
    }
}

/// The tree of a value that no type has. Each check of it gives an issue.
pub fn foreign() -> Tree {
    Tree::Scalar(Value::List(vec![].into()))
}

/// The digits and the exponent, which the decimal class of each host reads without a loss.
pub fn decimal_text(n: &BigDecimal) -> String {
    let (digits, scale) = n.as_bigint_and_exponent();
    format!("{digits}E{}", -i128::from(scale))
}

/// The microseconds of a text that the strict mode reads as a `Duration`.
pub fn duration(text: &str) -> Option<i64> {
    crate::scalar::duration(text)
}

impl Mode {
    /// The mode that a caller names. The error is the text for the caller.
    pub fn read(name: &str) -> Result<Self, &'static str> {
        Mode::from_name(name).ok_or("the mode must be \"strict\" or \"lax\"")
    }
}

impl Extra {
    /// The `extra` that a generated module names. The error is the text for the caller.
    pub fn read(name: &str) -> Result<Self, &'static str> {
        Extra::from_name(name).ok_or("the extra must be \"ignore\" or \"forbid\"")
    }
}

impl Schema {
    /// The fields of an object type, and none for another type.
    pub fn fields(&self, id: TypeId) -> &[Field] {
        self.get(id).fields()
    }

    /// Whether the object type `id` has `@@extra(allow)`.
    pub fn keeps_extra(&self, id: TypeId) -> bool {
        self.extra_of(self.get(id)) == Extra::Allow
    }

    /// What selects the member of a union, and nothing for another type.
    pub fn discriminator(&self, id: TypeId) -> Option<&Discriminator> {
        match &self.get(id).kind {
            TypeKind::Union { discriminator, .. } => discriminator.as_ref(),
            _ => None,
        }
    }

    /// The member of the union `id` that the text of its discriminator selects. Another type gives itself.
    /// The error is the issue of the key with the discriminator.
    pub fn member<T: AsRef<str>>(&self, id: TypeId, text: impl FnOnce(&Discriminator) -> Option<T>) -> Result<TypeId, Issue> {
        let TypeKind::Union { members, discriminator } = &self.get(id).kind else { return Ok(id) };
        let Some(d) = discriminator else { return Ok(members[0]) };
        match text(d).and_then(|text| d.literals.iter().position(|literal| literal == text.as_ref())) {
            Some(i) => Ok(members[i]),
            None => Err(Issue { path: vec![PathPart::Key(d.key.clone())], ..Issue::not_one_of(Code::Discriminator, &d.literals) }),
        }
    }

    /// [`Schema::member`] for a value with the names of the fields.
    pub fn member_of(&self, id: TypeId, value: &Value) -> Result<TypeId, Issue> {
        self.member(id, |d| match value {
            Value::Object(entries) => entries.iter().find(|(name, _)| *name == d.field).and_then(|(_, value)| match value {
                Value::String(text) => Some(text),
                _ => None,
            }),
            _ => None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_budget_ends_in_the_size_issue() {
        let budget = Budget::default();
        assert_eq!(budget.take(MAX_VALUES - 1), Ok(()));
        assert_eq!(budget.take(1), Ok(()));
        assert_eq!(budget.take(1), Err(Issue::size()));
        assert_eq!(Budget::default().take(usize::MAX), Err(Issue::size()));
    }

    #[test]
    fn the_text_of_a_decimal_has_all_digits() {
        for (text, wanted) in [("12.50", "1250E-2"), ("-3", "-3E0"), ("1E+20", "1E20")] {
            assert_eq!(decimal_text(&text.parse().unwrap()), wanted);
        }
    }
}
