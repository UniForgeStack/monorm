//! Turns the values of JavaScript into the values of the validator, and back. The validator has all the rules.

mod hooks;
mod input;
mod js;
mod output;

use napi::bindgen_prelude::{FromNapiValue, ToNapiValue};
use napi::{sys, Env};
use napi_derive::napi;

use input::Names;
use js::{Js, V};
use vali::json::{self, Direction, SchemaOptions, Target};
use vali::{cli, codegen, host, Extra, Imports, Mode, Options, Tree, TypeId, Value};

/// The host error is an exception of the code of a value, or a failed call of Node-API.
type Fail = vali::host::Fail<napi::Error>;

/// Any value of JavaScript, with no conversion.
pub struct Raw(V);

impl FromNapiValue for Raw {
    unsafe fn from_napi_value(_: sys::napi_env, value: V) -> napi::Result<Self> {
        Ok(Raw(value))
    }
}

impl ToNapiValue for Raw {
    unsafe fn to_napi_value(_: sys::napi_env, value: Self) -> napi::Result<V> {
        Ok(value.0)
    }
}

/// The types of one generated module.
#[napi]
pub struct Schema {
    schema: vali::Schema,
}

/// A schema for one call, with what the caller gives to that call.
/// The caller keeps these values: a reference from here to a hook that uses its own schema is a cycle that no collector sees.
struct Host<'a> {
    schema: &'a vali::Schema,
    /// The classes.
    decimal: V,
    duration: V,
    /// Makes the error from a list of issues.
    error: V,
    /// Calls a hook with its name, the value and the context, and gives an array of new issues.
    call_hook: V,
    /// The symbol of the text that a `Decimal` was made from: the class drops the zeros at the end.
    decimal_text: V,
}

#[napi]
impl Schema {
    #[napi(constructor)]
    pub fn new(text: String, mode: String, extra: String, imports: Option<Vec<String>>) -> napi::Result<Self> {
        let schema = vali::parse_with(&text, imports.map_or_else(Imports::default, |names| Imports::read(&names))).map_err(|e| napi::Error::from_reason(format!("{}:{}: {}", e.pos.line, e.pos.col, e.msg)))?;
        let schema = schema.with_mode(read_mode(&mode)?).with_extra(Extra::read(&extra).map_err(napi::Error::from_reason)?);
        Ok(Schema { schema })
    }

    /// The number of a type, for the other methods.
    #[napi(js_name = "type")]
    pub fn target(&self, name: String) -> napi::Result<u32> {
        let index = self.schema.types().iter().position(|target| target.name == name);
        index.map(|index| index as u32).ok_or_else(|| napi::Error::from_reason(format!("no type `{name}` in the schema")))
    }

    #[napi(catch_unwind)]
    #[allow(clippy::too_many_arguments)]
    pub fn parse(&self, env: Env, host: Raw, target: u32, value: Raw, mode: Option<String>, shape_only: bool, context: Raw) -> napi::Result<Raw> {
        let (js, id, options) = (Js(env.raw()), self.id(target)?, options(mode, shape_only)?);
        self.host(js, host.0)?.finish(js, |host| {
            let tree = input::tree(host, js, id, value.0, Names::Wire)?;
            output::value(host, js, id, &host.parsed(js, id, tree, options, context.0)?, Names::Field)
        })
    }

    /// `parse` of a value with the names of the fields.
    #[napi(catch_unwind)]
    #[allow(clippy::too_many_arguments)]
    pub fn check(&self, env: Env, host: Raw, target: u32, value: Raw, mode: Option<String>, shape_only: bool, context: Raw) -> napi::Result<Raw> {
        let (js, id, options) = (Js(env.raw()), self.id(target)?, options(mode, shape_only)?);
        self.host(js, host.0)?.finish(js, |host| {
            let tree = input::typed_tree(host, js, id, value.0)?;
            output::value(host, js, id, &host.parsed(js, id, tree, options, context.0)?, Names::Field)
        })
    }

    /// `data` is a string or a `Uint8Array`.
    #[napi(catch_unwind)]
    #[allow(clippy::too_many_arguments)]
    pub fn parse_json(&self, env: Env, host: Raw, target: u32, data: Raw, mode: Option<String>, shape_only: bool, context: Raw) -> napi::Result<Raw> {
        let (js, id, options) = (Js(env.raw()), self.id(target)?, options(mode, shape_only)?);
        self.host(js, host.0)?.finish(js, |host| {
            let bytes = if js.type_of(data.0)? == sys::ValueType::napi_string {
                js.string(data.0)?.map_or_else(|units| input::encoded(&units), String::into_bytes)
            } else {
                js.uint8array(data.0)?.ok_or_else(|| napi::Error::from_reason("the JSON text must be a string or a `Uint8Array`"))?
            };
            output::value(host, js, id, &host.parsed(js, id, json::read(&bytes)?, options, context.0)?, Names::Field)
        })
    }

    #[napi(catch_unwind)]
    pub fn dump(&self, env: Env, host: Raw, target: u32, value: Raw) -> napi::Result<Raw> {
        let (js, id) = (Js(env.raw()), self.id(target)?);
        self.host(js, host.0)?.finish(js, |host| output::value(host, js, id, &host.typed(js, id, value.0)?, Names::Wire))
    }

    #[napi(catch_unwind)]
    pub fn dump_json(&self, env: Env, host: Raw, target: u32, value: Raw) -> napi::Result<Raw> {
        let (js, id) = (Js(env.raw()), self.id(target)?);
        self.host(js, host.0)?.finish(js, |host| {
            let text = json::write(&self.schema, id, &host.typed(js, id, value.0)?)?;
            Ok(js.str(std::str::from_utf8(&text).expect("the writer gives UTF-8"))?)
        })
    }

    /// `{ schema, gaps }`
    #[napi(catch_unwind)]
    pub fn json_schema(&self, env: Env, host: Raw, target: u32, output: bool, openapi: bool, target_name: String) -> napi::Result<Raw> {
        let (js, id) = (Js(env.raw()), self.id(target)?);
        let draft: Target = target_name.parse().map_err(napi::Error::from_reason)?;
        self.host(js, host.0)?.finish(js, |host| {
            let direction = if output { Direction::Output } else { Direction::Input };
            let found = json::schema(&self.schema, id, SchemaOptions { direction, openapi, target: draft });
            Ok(output::json_schema(host, js, &found)?)
        })
    }
}

impl Schema {
    fn id(&self, target: u32) -> napi::Result<TypeId> {
        let target = self.schema.types().get(target as usize);
        target.and_then(|target| self.schema.id(&target.name)).ok_or_else(|| napi::Error::from_reason("no such type in the schema"))
    }

    /// `values` is an array with the values of [`Host`].
    fn host(&self, js: Js, values: V) -> napi::Result<Host<'_>> {
        let value = |index| js.item(values, index);
        Ok(Host { schema: &self.schema, decimal: value(0)?, duration: value(1)?, error: value(2)?, call_hook: value(3)?, decimal_text: value(4)? })
    }
}

impl Host<'_> {
    fn check(&self, id: TypeId, tree: Tree, options: Options) -> Result<Value, Fail> {
        self.schema.check(id, tree, options).map_err(Fail::Issues)
    }

    /// `check` and then the hooks.
    fn parsed(&self, js: Js, id: TypeId, tree: Tree, options: Options, context: V) -> Result<Value, Fail> {
        if options.shape_only || !self.schema.has_hooks(id) {
            return self.check(id, tree, options);
        }
        hooks::run(self, js, self.schema.check_with_hooks(id, tree, options), context)
    }

    /// The checked value of a value of JavaScript that has the types of its fields.
    fn typed(&self, js: Js, id: TypeId, value: V) -> Result<Value, Fail> {
        let tree = input::tree(self, js, id, value, Names::Field)?;
        self.check(id, tree, Options { shape_only: true, mode: Some(Mode::Strict) })
    }

    /// napi-rs replaces an exception that the code of a value threw, so that one stays pending and the result has no meaning.
    fn finish(&self, js: Js, run: impl FnOnce(&Self) -> Result<V, Fail>) -> napi::Result<Raw> {
        let thrown = match run(self) {
            Ok(value) => return Ok(Raw(value)),
            Err(Fail::Issues(issues)) => self.throw(js, js.list(issues.iter().map(|issue| output::issue(self, js, issue)))),
            Err(Fail::Host(e)) => e,
        };
        if js.is_throwing()? {
            return Ok(Raw(std::ptr::null_mut()));
        }
        Err(thrown)
    }

    /// Throw the error of the issues. The result is only for a failed call of Node-API.
    fn throw(&self, js: Js, issues: napi::Result<V>) -> napi::Error {
        let thrown = issues.and_then(|issues| js.throw(js.call(self.error, [issues])?));
        thrown.err().unwrap_or_else(|| napi::Error::from_reason("the value has issues"))
    }
}

fn options(mode: Option<String>, shape_only: bool) -> napi::Result<Options> {
    Ok(Options { shape_only, mode: mode.as_deref().map(read_mode).transpose()? })
}

fn read_mode(name: &str) -> napi::Result<Mode> {
    Mode::read(name).map_err(napi::Error::from_reason)
}

#[napi]
pub const FORMAT: u32 = codegen::FORMAT;

#[napi]
pub const MAX_ISSUES: u32 = vali::MAX_ISSUES as u32;

/// The microseconds of the text of a duration, and nothing for another text.
#[napi(ts_return_type = "bigint | null")]
pub fn duration(env: Env, text: String) -> napi::Result<Option<Raw>> {
    host::duration(&text).map(|micros| Js(env.raw()).new_bigint(micros).map(Raw)).transpose()
}

/// What a command gives.
#[napi(object)]
pub struct Ran {
    pub code: u8,
    pub stdout: String,
    pub stderr: String,
}

#[napi(catch_unwind)]
pub fn run(program: String, arguments: Vec<String>) -> Ran {
    let out = cli::run(&program, &arguments);
    Ran { code: out.code, stdout: out.stdout, stderr: out.stderr }
}
