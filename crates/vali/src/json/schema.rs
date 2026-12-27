//! The JSON Schema of a type, draft 2020-12 or draft-07, and the list of what it does not say.

mod pattern;

use crate::json::write;
use crate::{Bounds, Extra, Field, FieldDefault, FieldType, Mode, Number, Rules, Scalar, Schema, Tree, TypeDecl, TypeId, TypeKind, Value};

/// The side of the check that a JSON Schema describes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    /// The JSON that the check reads. A key with a default can be absent.
    Input,
    /// The JSON that [`write`](super::write) gives. Only a key with `@optional` can be absent.
    Output,
}

/// The draft of JSON Schema.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Target {
    #[default]
    Draft202012,
    Draft07,
}

impl std::str::FromStr for Target {
    type Err = String;

    /// The names are the targets of Standard JSON Schema.
    fn from_str(name: &str) -> Result<Self, String> {
        match name {
            "draft-2020-12" => Ok(Target::Draft202012),
            "draft-07" => Ok(Target::Draft07),
            _ => Err(format!("unknown target `{name}`; the targets are `draft-2020-12` and `draft-07`")),
        }
    }
}

impl Target {
    /// The URI of the draft, and the keyword that holds the types.
    fn words(self) -> (&'static str, &'static str) {
        match self {
            Target::Draft202012 => ("https://json-schema.org/draft/2020-12/schema", "$defs"),
            Target::Draft07 => ("http://json-schema.org/draft-07/schema#", "definitions"),
        }
    }
}

/// What [`schema`] writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SchemaOptions {
    pub direction: Direction,
    /// Add the OpenAPI `discriminator` of a union. Ajv in its strict mode refuses this keyword.
    pub openapi: bool,
    pub target: Target,
}

impl From<Direction> for SchemaOptions {
    fn from(direction: Direction) -> Self {
        SchemaOptions { direction, openapi: false, target: Target::default() }
    }
}

/// The result of [`schema`].
#[derive(Clone, Debug, PartialEq)]
pub struct JsonSchema {
    /// [`write_tree`](super::write_tree) gives its text.
    pub schema: Tree,
    /// In the order of the types, then of the fields.
    pub gaps: Vec<Gap>,
}

/// A part of a type that its JSON Schema does not say.
/// The schema can then accept a value that the check refuses, or refuse one that the check accepts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Gap {
    pub type_name: String,
    /// The name of the field, not its key in the input; `None` for a gap of the type.
    pub field: Option<String>,
    /// The attribute, such as `@range` or `@@check`.
    pub rule: &'static str,
    pub reason: String,
}

/// The JSON Schema of the type `id`: a `$ref` to it, and each type that it reaches in `$defs`, in the order of the source.
/// [`Target::Draft07`] has `definitions` in place of `$defs`.
/// It reads no keyword next to a `$ref`, so a `$ref` with other keywords is in an `allOf`.
///
/// Some facts are the same for each type, and are not in the gaps:
/// - `integer` also accepts `1.0`, which the strict mode refuses
/// - `format` and `contentEncoding` are notes that a validator can ignore
/// - a validator can accept the second 60 and the year 0, which the check refuses
/// - the check reads a `Float` as the nearest value before its `@range`; a validator can compare the exact number
/// - the check has limits on the depth of a value, on the digits of a `Decimal` and on the size of a `Float` and of a `Duration`
/// - [`Options::mode`](crate::Options::mode) and [`Options::shape_only`](crate::Options::shape_only) belong to one check, and the schema does not know them
pub fn schema(schema: &Schema, id: TypeId, options: impl Into<SchemaOptions>) -> JsonSchema {
    let SchemaOptions { direction, openapi, target: draft } = options.into();
    let (uri, keyword) = draft.words();
    let modes = reached(schema, id);
    let mut builder = Builder { schema, direction, openapi, draft, owner: "", gaps: vec![] };
    let mut definitions = vec![];
    for (target, modes) in schema.types().iter().zip(modes) {
        if modes.is_empty() {
            continue;
        }
        builder.owner = &target.name;
        let has_scalar = match &target.kind {
            TypeKind::Object(_) => true,
            TypeKind::Named { ty, .. } => matches!(schema.innermost(ty), FieldType::Scalar(_)),
            _ => false,
        };
        if direction == Direction::Input && modes.contains(&Mode::Lax) && has_scalar {
            builder.gap(None, "@@mode", "lax mode accepts more forms of a scalar, such as a number in a string".into());
        }
        definitions.push((target.name.clone(), builder.declared(target)));
    }
    let mut root = keywords([("$schema", text(uri)), ("$ref", reference(draft, schema.get(id))), (keyword, Tree::Object(definitions))]);
    if draft == Target::Draft07 {
        wrap_ref(&mut root);
    }
    JsonSchema { schema: Tree::Object(root), gaps: builder.gaps }
}

/// The modes in which a value of the type `id` can reach each type; none for a type that it does not reach.
fn reached(schema: &Schema, id: TypeId) -> Vec<Vec<Mode>> {
    let mut modes = vec![vec![]; schema.types().len()];
    let mut open = vec![(id, schema.mode)];
    while let Some((id, around)) = open.pop() {
        let target = schema.get(id);
        let mode = target.mode.unwrap_or(around);
        if modes[id.0].contains(&mode) {
            continue;
        }
        modes[id.0].push(mode);
        let next = |ty: &FieldType| match ty.in_lists() {
            FieldType::Type(id) => Some((*id, mode)),
            _ => None,
        };
        match &target.kind {
            TypeKind::Object(fields) => open.extend(fields.iter().filter_map(|field| next(&field.ty))),
            TypeKind::Named { ty, .. } => open.extend(next(ty)),
            TypeKind::Union { members, .. } => open.extend(members.iter().map(|id| (*id, mode))),
            TypeKind::Enum(_) | TypeKind::Literals(_) => {}
        }
    }
    modes
}

/// The strict form of a `Time`.
const TIME: &str = r"^([01][0-9]|2[0-3]):[0-5][0-9]:[0-5][0-9](\.[0-9]+)?$";
/// The strict forms of a `Duration`.
const DURATION: &str = concat!(
    r"^[+-]?(([0-9]+ )?[0-9]+:[0-5][0-9]:[0-5][0-9](\.[0-9]{1,6})?",
    r"|(PT|pt)([0-9]+[Hh]([0-9]+[Mm])?([0-9]+(\.[0-9]{1,6})?[Ss])?|[0-9]+[Mm]([0-9]+(\.[0-9]{1,6})?[Ss])?|[0-9]+(\.[0-9]{1,6})?[Ss]))$"
);

type Keywords = Vec<(String, Tree)>;

/// The keywords for the items and for the count of a list.
const LIST: (&str, [&str; 2]) = ("items", ["minItems", "maxItems"]);
/// The keywords for the values and for the count of a map.
const MAP: (&str, [&str; 2]) = ("additionalProperties", ["minProperties", "maxProperties"]);

struct Builder<'a> {
    schema: &'a Schema,
    direction: Direction,
    openapi: bool,
    draft: Target,
    /// The name of the type in work.
    owner: &'a str,
    gaps: Vec<Gap>,
}

/// Where the rules of a field or of a named type hold.
#[derive(Clone, Copy)]
struct Place<'a> {
    /// `None` for a named type.
    field: Option<&'a Field>,
    rules: &'a Rules,
    /// `@length` counts the value at this place, not the items of a list around it.
    has_length: bool,
}

impl<'a> Place<'a> {
    fn item(self) -> Self {
        Place { has_length: false, ..self }
    }

    fn length(self) -> Option<&'a Bounds<u32>> {
        self.rules.length.as_ref().filter(|_| self.has_length)
    }

    fn put_count(self, out: &mut Keywords, names: [&str; 2]) {
        if let Some(bounds) = self.length() {
            put_ends(out, names, bounds, |n| u64::from(*n).into());
        }
    }
}

impl Builder<'_> {
    fn gap(&mut self, field: Option<&Field>, rule: &'static str, reason: String) {
        self.gaps.push(Gap { type_name: self.owner.into(), field: field.map(|field| field.name.clone()), rule, reason });
    }

    fn declared(&mut self, target: &TypeDecl) -> Tree {
        let mut out = self.shape(target);
        describe(&mut out, &target.description);
        if self.draft == Target::Draft07 {
            wrap_ref(&mut out);
        }
        Tree::Object(out)
    }

    fn shape(&mut self, target: &TypeDecl) -> Keywords {
        match &target.kind {
            TypeKind::Object(fields) => self.object(target, fields),
            TypeKind::Named { ty, rules } => self.typed(Place { field: None, rules, has_length: true }, ty, false),
            TypeKind::Enum(accepted) | TypeKind::Literals(accepted) => keywords([("type", text("string")), ("enum", Tree::List(accepted.iter().map(|value| text(value)).collect()))]),
            TypeKind::Union { members, discriminator } => {
                let (schema, draft) = (self.schema, self.draft);
                let members: Vec<_> = members.iter().map(|id| schema.get(*id)).collect();
                let mut out = keywords([("oneOf", Tree::List(members.iter().map(|member| object([("$ref", reference(draft, member))])).collect()))]);
                // The check does not select a member by a default.
                if let Some(d) = discriminator.as_ref().filter(|d| members.iter().any(|member| self.can_lack(member, &d.field))) {
                    out.push(("required".into(), Tree::List(vec![text(&d.key)])));
                }
                if let Some(d) = discriminator.as_ref().filter(|_| self.openapi) {
                    let mapping = d.literals.iter().zip(&members).map(|(literal, member)| (literal.clone(), reference(draft, member))).collect();
                    out.push(("discriminator".into(), object([("propertyName", text(&d.key)), ("mapping", Tree::Object(mapping))])));
                }
                out
            }
        }
    }

    fn can_lack(&self, target: &TypeDecl, name: &str) -> bool {
        matches!(&target.kind, TypeKind::Object(fields) if fields.iter().any(|field| field.name == name && !self.is_required(field)))
    }

    fn is_required(&self, field: &Field) -> bool {
        !field.optional && (self.direction == Direction::Output || field.default.is_none())
    }

    fn object(&mut self, target: &TypeDecl, fields: &[Field]) -> Keywords {
        let properties = fields.iter().map(|field| (field.wire_name().into(), Tree::Object(self.field(field)))).collect();
        let mut out = keywords([("type", text("object")), ("properties", Tree::Object(properties))]);
        let required: Vec<_> = fields.iter().filter(|field| self.is_required(field)).map(|field| text(field.wire_name())).collect();
        if !required.is_empty() {
            out.push(("required".into(), Tree::List(required)));
        }
        match self.schema.extra_of(target) {
            Extra::Ignore => {}
            extra => out.push(("additionalProperties".into(), Tree::Boolean(extra == Extra::Allow))),
        }
        for check in &target.checks {
            let (field, rule) = match check.field {
                Some(i) => (Some(&fields[i]), "@check"),
                None => (None, "@@check"),
            };
            self.gap(field, rule, format!("JSON Schema has no expressions: `{}`", check.expression));
        }
        for hook in &target.hooks {
            let (field, rule) = match hook.field {
                Some(i) => (Some(&fields[i]), "@hook"),
                None => (None, "@@hook"),
            };
            self.gap(field, rule, format!("JSON Schema calls no function: `{}`", hook.name));
        }
        out
    }

    fn field(&mut self, field: &Field) -> Keywords {
        let mut out = self.typed(Place { field: Some(field), rules: &field.rules, has_length: true }, &field.ty, field.nullable);
        describe(&mut out, &field.description);
        match &field.default {
            Some(FieldDefault::Value(value)) if self.direction == Direction::Input => out.push(("default".into(), write::field_tree(self.schema, field, value))),
            Some(FieldDefault::Now | FieldDefault::Today) if self.direction == Direction::Input => self.gap(Some(field), "@default", "the default is the time of the check".into()),
            _ => {}
        }
        if self.draft == Target::Draft07 {
            wrap_ref(&mut out);
        }
        out
    }

    fn typed(&mut self, place: Place, ty: &FieldType, can_be_null: bool) -> Keywords {
        let mut out = match ty {
            FieldType::Literal(literal) => keywords([("const", text(literal))]),
            FieldType::Scalar(scalar) => {
                let mut out = self.scalar(*scalar);
                out.extend(self.rules(place, *scalar, false, true));
                out
            }
            FieldType::List(items) | FieldType::Map(items) => {
                let (name, (of, count)) = if matches!(ty, FieldType::Map(_)) { ("object", MAP) } else { ("array", LIST) };
                let item = self.typed(place.item(), &items.ty, items.nullable);
                let mut out = keywords([("type", text(name)), (of, Tree::Object(item))]);
                place.put_count(&mut out, count);
                out
            }
            FieldType::Type(id) => {
                let mut out = keywords([("$ref", reference(self.draft, self.schema.get(*id)))]);
                out.extend(self.added(place, ty, self.changes_text(ty)));
                if self.draft == Target::Draft07 {
                    wrap_ref(&mut out);
                }
                out
            }
        };
        if can_be_null {
            out = nullable(out);
        }
        out
    }

    /// The keywords of the rules at `place`, which stand next to the `$ref` of the named type `ty`.
    fn added(&mut self, place: Place, ty: &FieldType, is_changed: bool) -> Keywords {
        let ty = self.schema.target(ty);
        match ty {
            FieldType::Scalar(scalar) => self.rules(place, *scalar, is_changed, false),
            FieldType::List(items) | FieldType::Map(items) => {
                let (of, count) = if matches!(ty, FieldType::Map(_)) { MAP } else { LIST };
                let mut out = vec![];
                let item = self.added(place.item(), &items.ty, is_changed);
                if !item.is_empty() {
                    out.push((of.into(), Tree::Object(item)));
                }
                place.put_count(&mut out, count);
                out
            }
            FieldType::Literal(_) | FieldType::Type(_) => vec![],
        }
    }

    /// Is there a `@trim` or a `@lower` in the named types that lead from `ty` to its innermost items?
    fn changes_text<'t>(&'t self, mut ty: &'t FieldType) -> bool {
        loop {
            ty = match ty {
                FieldType::List(items) | FieldType::Map(items) => &items.ty,
                FieldType::Type(id) => match &self.schema.get(*id).kind {
                    TypeKind::Named { rules, .. } if rules.trim || rules.lower => return true,
                    TypeKind::Named { ty, .. } => ty,
                    _ => return false,
                },
                FieldType::Scalar(_) | FieldType::Literal(_) => return false,
            }
        }
    }

    fn scalar(&self, scalar: Scalar) -> Keywords {
        let format = |name| keywords([("type", text("string")), ("format", text(name))]);
        match scalar {
            Scalar::Int | Scalar::BigInt => keywords([("type", text("integer"))]),
            Scalar::Float => keywords([("type", text("number"))]),
            Scalar::Boolean => keywords([("type", text("boolean"))]),
            Scalar::String => keywords([("type", text("string"))]),
            Scalar::DateTime => format("date-time"),
            Scalar::Date => format("date"),
            // The formats `time` and `duration` have other forms: an offset, and no sign or fraction.
            Scalar::Time => keywords([("type", text("string")), ("pattern", text(TIME))]),
            Scalar::Duration => keywords([("type", text("string")), ("pattern", text(DURATION))]),
            Scalar::Uuid => format("uuid"),
            Scalar::Json => keywords([("type", Tree::List(["boolean", "number", "string", "array", "object"].map(text).into()))]),
            Scalar::Decimal => {
                let types = match self.direction {
                    Direction::Input => Tree::List(vec![text("string"), text("number")]),
                    Direction::Output => text("string"),
                };
                keywords([("type", types), ("pattern", text(r"^-?[0-9]+(\.[0-9]+)?$"))])
            }
            Scalar::Bytes => keywords([("type", text("string")), ("contentEncoding", text("base64"))]),
        }
    }

    /// The keywords of the rules for a scalar. `is_changed` tells that a named type below the place has a `@trim` or a `@lower`.
    /// `has_limits` adds the limits of the scalar itself.
    fn rules(&mut self, place: Place, scalar: Scalar, is_changed: bool, has_limits: bool) -> Keywords {
        let limits = match scalar {
            Scalar::Int => Some((i32::MIN.into(), i32::MAX.into())),
            Scalar::BigInt => Some((i64::MIN, i64::MAX)),
            _ => None,
        };
        match scalar {
            Scalar::Int | Scalar::BigInt | Scalar::Float => number_rules(place.rules, limits.filter(|_| has_limits)),
            Scalar::String => self.string_rules(place, is_changed),
            Scalar::Decimal if place.rules.range.is_some() => {
                self.gap(place.field, "@range", "a `Decimal` is a string, and JSON Schema compares only numbers".into());
                vec![]
            }
            Scalar::Bytes if place.length().is_some() => {
                self.gap(place.field, "@length", "it counts bytes, and JSON Schema counts the characters of the base64 text".into());
                vec![]
            }
            _ => vec![],
        }
    }

    fn string_rules(&mut self, place: Place, is_changed: bool) -> Keywords {
        let Place { field, rules, .. } = place;
        let mut out = vec![];
        let changes = [("@trim", rules.trim, "the check removes the white space at both ends"), ("@lower", rules.lower, "the check writes the text in lower case")];
        for (rule, _, reason) in changes.into_iter().filter(|(_, is_set, _)| *is_set) {
            self.gap(field, rule, reason.into());
        }
        let is_changed = self.direction == Direction::Input && (is_changed || rules.trim || rules.lower);
        let after = "the check applies it to the text after `@trim` and `@lower`";
        match place.length() {
            Some(_) if is_changed => self.gap(field, "@length", after.into()),
            Some(bounds) => put_ends(&mut out, ["minLength", "maxLength"], bounds, |n| u64::from(*n).into()),
            None => {}
        }
        match &rules.pattern {
            Some(_) if is_changed => self.gap(field, "@pattern", after.into()),
            Some(pattern) if pattern::is_portable(pattern.as_str()) => out.push(("pattern".into(), text(pattern.as_str()))),
            Some(pattern) => self.gap(field, "@pattern", format!("the pattern `{}` can have another meaning in ECMA-262", pattern.as_str())),
            None => {}
        }
        out
    }
}

fn describe(out: &mut Keywords, description: &Option<String>) {
    out.extend(description.as_ref().map(|d| ("description".into(), text(d))));
}

fn number_rules(rules: &Rules, limits: Option<(i64, i64)>) -> Keywords {
    let (min, max) = rules.range.as_ref().map_or((None, None), |bounds| (bounds.min.as_ref(), bounds.max.as_ref()));
    let ends = [("minimum", min, limits.map(|l| l.0)), ("maximum", max, limits.map(|l| l.1))];
    ends.into_iter().filter_map(|(keyword, end, limit)| Some((keyword.into(), Tree::Number(end.and_then(number_of).or(limit.map(Number::from))?)))).collect()
}

/// Move a `$ref` that has other keywords beside it into an `allOf`.
fn wrap_ref(out: &mut Keywords) {
    if out.len() < 2 {
        return;
    }
    if let Some(at) = out.iter().position(|(name, _)| name == "$ref") {
        let reference = out.remove(at);
        out.insert(at, ("allOf".into(), Tree::List(vec![Tree::Object(vec![reference])])));
    }
}

/// The same keywords for a value that can also be `null`.
fn nullable(mut item: Keywords) -> Keywords {
    match item.first_mut() {
        Some((keyword, types)) if keyword == "type" => {
            match types {
                Tree::List(types) => types.push(text("null")),
                one => *one = Tree::List(vec![one.clone(), text("null")]),
            }
            item
        }
        _ => keywords([("anyOf", Tree::List(vec![Tree::Object(item), object([("type", text("null"))])]))]),
    }
}

fn put_ends<T>(out: &mut Keywords, names: [&str; 2], bounds: &Bounds<T>, number: impl Fn(&T) -> Number) {
    for (name, end) in names.into_iter().zip([&bounds.min, &bounds.max]) {
        out.extend(end.as_ref().map(|end| (name.into(), Tree::Number(number(end)))));
    }
}

fn number_of(value: &Value) -> Option<Number> {
    match value {
        Value::Int(n) => Some(i64::from(*n).into()),
        Value::BigInt(n) => Some((*n).into()),
        Value::Float(n) => Number::from_f64(*n),
        _ => None,
    }
}

fn reference(draft: Target, target: &TypeDecl) -> Tree {
    // A `$ref` is a URI, which has no letters out of ASCII.
    let name: String = target.name.bytes().map(|b| if b.is_ascii_alphanumeric() || b == b'_' { char::from(b).into() } else { format!("%{b:02X}") }).collect();
    Tree::Text(format!("#/{}/{name}", draft.words().1))
}

fn text(text: &str) -> Tree {
    Tree::Text(text.into())
}

fn keywords<const N: usize>(keywords: [(&str, Tree); N]) -> Keywords {
    keywords.map(|(name, value)| (name.into(), value)).into()
}

fn object<const N: usize>(members: [(&str, Tree); N]) -> Tree {
    Tree::Object(keywords(members))
}

#[cfg(test)]
mod tests;
