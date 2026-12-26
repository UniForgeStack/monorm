//! Turns the values of JavaScript into the values of the validator, and back. The validator has all the rules.

mod input;
mod js;
mod output;

use napi::bindgen_prelude::{FromNapiValue, ToNapiValue};
use napi::{sys, Env};
use napi_derive::napi;

use input::Names;
use js::{Js, V};
use vali::json::{self, Direction};
use vali::{cli, codegen, host, Mode, Options, Tree, TypeId, Value};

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
    decimal: sys::napi_ref,
    duration: sys::napi_ref,
    /// Makes the error from a list of issues.
    error: sys::napi_ref,
}

#[napi]
impl Schema {
    #[napi(constructor)]
    pub fn new(env: Env, text: String, mode: String, decimal: Raw, duration: Raw, error: Raw) -> napi::Result<Self> {
        let js = Js(env.raw());
        let schema = vali::parse(&text).map_err(|e| napi::Error::from_reason(format!("{}:{}: {}", e.pos.line, e.pos.col, e.msg)))?;
        let schema = schema.with_mode(read_mode(&mode)?);
        Ok(Schema { schema, decimal: js.reference(decimal.0)?, duration: js.reference(duration.0)?, error: js.reference(error.0)? })
    }

    /// The number of a type, for the other methods.
    #[napi(js_name = "type")]
    pub fn target(&self, name: String) -> napi::Result<u32> {
        let index = self.schema.types().iter().position(|target| target.name == name);
        index.map(|index| index as u32).ok_or_else(|| napi::Error::from_reason(format!("no type `{name}` in the schema")))
    }

    #[napi(catch_unwind)]
    pub fn parse(&self, env: Env, target: u32, value: Raw, mode: Option<String>, shape_only: bool) -> napi::Result<Raw> {
        let (js, id, options) = (Js(env.raw()), self.id(target)?, options(mode, shape_only)?);
        self.finish(js, || {
            let tree = input::tree(self, js, id, value.0, Names::Wire)?;
            output::value(self, js, id, self.check(id, tree, options)?, Names::Field)
        })
    }

    /// `data` is a string or a `Uint8Array`.
    #[napi(catch_unwind)]
    pub fn parse_json(&self, env: Env, target: u32, data: Raw, mode: Option<String>, shape_only: bool) -> napi::Result<Raw> {
        let (js, id, options) = (Js(env.raw()), self.id(target)?, options(mode, shape_only)?);
        self.finish(js, || {
            let bytes = if js.type_of(data.0)? == sys::ValueType::napi_string {
                js.string(data.0)?.map_or_else(|units| input::encoded(&units), String::into_bytes)
            } else {
                js.uint8array(data.0)?.ok_or_else(|| napi::Error::from_reason("the JSON text must be a string or a `Uint8Array`"))?
            };
            output::value(self, js, id, self.check(id, json::read(&bytes)?, options)?, Names::Field)
        })
    }

    #[napi(catch_unwind)]
    pub fn dump(&self, env: Env, target: u32, value: Raw) -> napi::Result<Raw> {
        let (js, id) = (Js(env.raw()), self.id(target)?);
        self.finish(js, || output::value(self, js, id, self.typed(js, id, value.0)?, Names::Wire))
    }

    #[napi(catch_unwind)]
    pub fn dump_json(&self, env: Env, target: u32, value: Raw) -> napi::Result<Raw> {
        let (js, id) = (Js(env.raw()), self.id(target)?);
        self.finish(js, || {
            let text = json::write(&self.schema, id, &self.typed(js, id, value.0)?)?;
            Ok(js.str(std::str::from_utf8(&text).expect("the writer gives UTF-8"))?)
        })
    }

    /// `{ schema, gaps }`
    #[napi(catch_unwind)]
    pub fn json_schema(&self, env: Env, target: u32, output: bool) -> napi::Result<Raw> {
        let (js, id) = (Js(env.raw()), self.id(target)?);
        self.finish(js, || {
            let found = json::schema(&self.schema, id, if output { Direction::Output } else { Direction::Input });
            Ok(output::json_schema(self, js, &found)?)
        })
    }
}

impl Schema {
    fn id(&self, target: u32) -> napi::Result<TypeId> {
        let target = self.schema.types().get(target as usize);
        target.and_then(|target| self.schema.id(&target.name)).ok_or_else(|| napi::Error::from_reason("no such type in the schema"))
    }

    fn check(&self, id: TypeId, tree: Tree, options: Options) -> Result<Value, Fail> {
        self.schema.check(id, tree, options).map_err(Fail::Issues)
    }

    /// The checked value of a value of JavaScript that has the types of its fields.
    fn typed(&self, js: Js, id: TypeId, value: V) -> Result<Value, Fail> {
        let tree = input::tree(self, js, id, value, Names::Field)?;
        self.check(id, tree, Options { shape_only: true, mode: Some(Mode::Strict) })
    }

    /// napi-rs replaces an exception that the code of a value threw, so that one stays pending and the result has no meaning.
    fn finish(&self, js: Js, run: impl FnOnce() -> Result<V, Fail>) -> napi::Result<Raw> {
        let thrown = match run() {
            Ok(value) => return Ok(Raw(value)),
            Err(Fail::Issues(issues)) => output::issues(self, js, &issues).and_then(|issues| js.throw(js.call(js.deref(self.error)?, issues)?)),
            Err(Fail::Host(e)) => Err(e),
        };
        match thrown {
            Err(e) if !js.is_throwing()? => Err(e),
            _ => Ok(Raw(std::ptr::null_mut())),
        }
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
