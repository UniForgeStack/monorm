//! The admin service (feature `admin`): `monorm-admin` planned from the prepared schema and
//! called in memory. This file only converts between JS values and the crate's JSON.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use monorm_admin::{AuthConfig, BoxFuture, BridgeError, CallContext, Config, HostBridge, Logger, Routed, Server, Site};
use monorm_engine::db::Executor;
use napi::bindgen_prelude::{Buffer, FnArgs, Function, Promise, PromiseRaw};
use napi::threadsafe_function::ThreadsafeFunction;
use napi::{Env, Status};
use napi_derive::napi;
use serde_json::Value;

use crate::{Engine, JsSchema, Trace, Transaction};

/// `(name, transaction or null, payload JSON, scope JSON)`, spread into four JS arguments
/// (`FnArgs`; a plain tuple would arrive as one array). The Promise gives an envelope JSON.
type Args = FnArgs<(String, Option<Transaction>, String, String)>;
type Dispatch = ThreadsafeFunction<Args, Promise<String>, Args, Status, false, true>;

/// Calls the host functions (async functions of `(database, args)`) through one JS dispatch function that runs
/// each one in `Database.bindRequest`. A Promise cannot be cancelled: a request that times out stops waiting
/// and the JS work runs to its end; the handler rolls the transaction back.
struct NodeBridge {
    dispatch: Arc<Dispatch>,
}

impl HostBridge for NodeBridge {
    fn call(&self, name: &str, payload: Value, ctx: CallContext) -> BoxFuture<Result<Value, BridgeError>> {
        let args: Args = (
            name.to_owned(),
            ctx.tx.map(|inner| Transaction { inner }),
            payload.to_string(),
            ctx.scope.to_string(),
        )
            .into();
        let dispatch = self.dispatch.clone();
        Box::pin(async move {
            let promise = dispatch.call_async_catch(args).await.map_err(|e| BridgeError::Bridge(e.reason.clone()))?;
            let envelope = promise.await.map_err(|e| BridgeError::Bridge(e.reason.clone()))?;
            let envelope: Value = serde_json::from_str(&envelope).map_err(|e| BridgeError::Bridge(e.to_string()))?;
            if envelope["ok"].as_bool() == Some(true) {
                return Ok(envelope["value"].clone());
            }
            let text = |key: &str| envelope[key].as_str().unwrap_or_default().to_owned();
            Err(BridgeError::Host { kind: text("kind"), message: text("message") })
        })
    }
}

/// The login state of a served or in-memory router. The dispatch function is weak: it does not keep Node alive.
fn auth_config(dispatch: Function<'_, Args, Promise<String>>, security: Result<Arc<monorm_admin::Security>, monorm_admin::AdminError>) -> napi::Result<AuthConfig, String> {
    let security = security.map_err(admin_error)?;
    let dispatch = dispatch.build_threadsafe_function::<Args>().callee_handled::<false>().weak::<true>().build().map_err(status_error)?;
    Ok(AuthConfig { security, bridge: Arc::new(NodeBridge { dispatch: Arc::new(dispatch) }) })
}

/// A site: the resources of one schema and one config. It holds no connection.
#[napi]
pub struct AdminSite {
    site: Arc<Site>,
    handles: BTreeMap<String, String>,
}

#[napi(object)]
pub struct AdminResponse {
    pub status: u32,
    pub body: String,
}

/// The answer of `requestRaw`: the body is bytes, as a file download is not text.
#[napi(object)]
pub struct RawResponse {
    pub status: u32,
    /// `[name, value]` pairs.
    pub headers: Vec<Vec<String>>,
    pub body: Buffer,
}

#[napi]
impl AdminSite {
    /// The permission names of the chosen strategy: the gate first.
    #[napi(getter)]
    pub fn permissions(&self) -> Vec<String> {
        self.site.permission_names()
    }

    /// The host name that Rust gave to each local function id of the config.
    #[napi(getter)]
    pub fn handles(&self) -> HashMap<String, String> {
        self.handles.clone().into_iter().collect()
    }

    /// The warnings of the config, for example a search field that no index serves.
    #[napi(getter)]
    pub fn warnings(&self) -> Vec<String> {
        self.site.warnings.clone()
    }

    /// The base path of the UI, normalized: the cookies are scoped to it.
    #[napi(getter)]
    pub fn base_path(&self) -> String {
        self.site.base_path.clone()
    }

    /// The API prefix, normalized: `<base_path>/api` unless the config names one.
    #[napi(getter)]
    pub fn prefix(&self) -> String {
        self.site.prefix.clone()
    }

    /// The labels that the permission names use: the site label and the label of each resource.
    #[napi(getter)]
    pub fn labels(&self) -> Vec<String> {
        self.site.labels()
    }

    /// The detail URL of a record. `key_json` is a scalar, a list in key order or an object of key fields.
    /// Throws when the model is no resource or the key does not fit.
    #[napi]
    pub fn url(&self, resource: String, key_json: String) -> napi::Result<String> {
        let key: serde_json::Value = serde_json::from_str(&key_json).map_err(|e| napi::Error::from_reason(format!("key is not JSON: {e}")))?;
        self.site.url(&resource, &key).map_err(napi::Error::from_reason)
    }

    /// Whether the path leads to a route with a byte body or answer (a file, an export, a custom route): the client then calls `request_raw`.
    #[napi]
    pub fn is_raw(&self, path: String) -> bool {
        self.site.is_raw(&path)
    }

    /// One in-memory request. `user_json` is the JSON of the user, or null.
    /// `dispatch` runs the host calls of a `search_with` function. `body` is the JSON text of a write.
    #[napi]
    #[allow(clippy::too_many_arguments)]
    pub fn request<'env>(
        &self,
        env: &'env Env,
        engine: &Engine,
        method: String,
        path: String,
        user_json: Option<String>,
        trace: Option<&Trace>,
        dispatch: Option<Function<'env, Args, Promise<String>>>,
        body: Option<String>,
    ) -> napi::Result<PromiseRaw<'env, AdminResponse>> {
        let user = user_json.map(|j| serde_json::from_str(&j).map_err(|e| napi::Error::from_reason(format!("user is not JSON: {e}")))).transpose()?;
        let driver: Arc<dyn Executor> = engine.driver.clone();
        let conn = monorm_engine::trace::wrap(driver, trace.map(|t| &t.0));
        let site = self.site.clone();
        // The secret only numbers the host calls: no login runs on this path.
        let auth = dispatch.map(|d| auth_config(d, monorm_admin::security_with(Some("in-memory client: no login runs on this path"), Default::default()))).transpose().map_err(|e| napi::Error::from_reason(e.reason))?;
        env.spawn_future(async move {
            let (status, text) = monorm_admin::call_body(site, conn, &method, &path, user, auth, body.as_deref()).await;
            Ok(AdminResponse { status: u32::from(status), body: text })
        })
    }

    /// Like `request`, with a byte body of a given content type (a multipart upload) and a byte answer (a file download).
    #[napi]
    #[allow(clippy::too_many_arguments)]
    pub fn request_raw<'env>(
        &self,
        env: &'env Env,
        engine: &Engine,
        method: String,
        path: String,
        user_json: Option<String>,
        trace: Option<&Trace>,
        dispatch: Option<Function<'env, Args, Promise<String>>>,
        content_type: Option<String>,
        data: Option<Buffer>,
    ) -> napi::Result<PromiseRaw<'env, RawResponse>> {
        let user = user_json.map(|j| serde_json::from_str(&j).map_err(|e| napi::Error::from_reason(format!("user is not JSON: {e}")))).transpose()?;
        let driver: Arc<dyn Executor> = engine.driver.clone();
        let conn = monorm_engine::trace::wrap(driver, trace.map(|t| &t.0));
        let site = self.site.clone();
        let auth = dispatch.map(|d| auth_config(d, monorm_admin::security_with(Some("in-memory client: no login runs on this path"), Default::default()))).transpose().map_err(|e| napi::Error::from_reason(e.reason))?;
        let body = match (content_type, data) {
            (Some(kind), Some(bytes)) => Some((kind, bytes.to_vec())),
            (None, None) => None,
            _ => return Err(napi::Error::from_reason("contentType and data go together")),
        };
        env.spawn_future(async move {
            let (status, headers, bytes) = monorm_admin::call_full(site, conn, &method, &path, user, auth, body.as_ref().map(|(k, b)| (k.as_str(), b.clone()))).await;
            Ok(RawResponse { status: u32::from(status), headers: headers.into_iter().map(|(k, v)| vec![k, v]).collect(), body: Buffer::from(bytes) })
        })
    }

    /// The router that `serve` runs, called in memory, with login. `options_json` is `{"idle_timeout", "session_timeout", "origins"}`.
    /// Throws when an option is wrong or the secret is missing or short. `dispatch` runs one host call.
    #[napi]
    pub fn client<'env>(
        &self,
        engine: &Engine,
        dispatch: Function<'env, Args, Promise<String>>,
        secret: Option<String>,
        options_json: String,
        trace: Option<&Trace>,
    ) -> napi::Result<AdminRouter, String> {
        let options = monorm_admin::security_options(&options_json).map_err(admin_error)?;
        let auth = auth_config(dispatch, monorm_admin::security_with(secret.as_deref(), options))?;
        let security = auth.security.clone();
        let driver: Arc<dyn Executor> = engine.driver.clone();
        let conn = monorm_engine::trace::wrap(driver, trace.map(|t| &t.0));
        Ok(AdminRouter { routed: Routed::new(self.site.clone(), conn, auth, None), security })
    }

    /// Binds the socket and serves this site: `settings_json` is the text that `adminSettings` gave.
    /// Rejects when an admin table is absent or the socket cannot bind. `dispatch` runs one host call;
    /// `secret` is `MONORM_ADMIN_SECRET`. Throws when the settings are wrong or the secret is missing or short.
    #[napi]
    pub fn serve<'env>(
        &self,
        env: &'env Env,
        engine: &Engine,
        settings_json: String,
        dispatch: Function<'env, Args, Promise<String>>,
        secret: Option<String>,
    ) -> napi::Result<PromiseRaw<'env, AdminServer>, String> {
        let config: Config = serde_json::from_str(&settings_json).map_err(|e| napi::Error::new("settings.invalid_value".to_string(), format!("settings are not JSON: {e}")))?;
        let config = config.with_env_secret(|name| std::env::var(name).ok());
        let mut serve_config = config.serve_config();
        serve_config.auth = Some(auth_config(dispatch, config.security(secret.as_deref()))?);
        let driver = engine.driver.clone();
        let site = self.site.clone();
        env.spawn_future(async move {
            let server = monorm_admin::serve(site, driver, serve_config, Logger::stderr()).await.map_err(napi::Error::from_reason)?;
            Ok(AdminServer { server: Arc::new(server) })
        })
        .map_err(status_error)
    }
}

#[napi(object)]
pub struct RouterReply {
    pub status: u32,
    /// `[name, value]` pairs; every `set-cookie` stays.
    pub headers: Vec<Vec<String>>,
    pub body: String,
}

/// The served router with login, called in memory (the guard, CSRF, cookies and headers run as on a socket).
#[napi]
pub struct AdminRouter {
    routed: Routed,
    security: Arc<monorm_admin::Security>,
}

#[napi]
impl AdminRouter {
    /// Moves the clock of this router forward by `secs` seconds: a test ends a session without a wait.
    #[napi]
    pub fn advance_clock(&self, secs: i64) {
        self.security.advance(secs);
    }

    /// `headers` is a list of `[name, value]` pairs.
    #[napi]
    pub fn request<'env>(
        &self,
        env: &'env Env,
        method: String,
        path: String,
        headers: Vec<Vec<String>>,
        body: Option<String>,
        ip: String,
    ) -> napi::Result<PromiseRaw<'env, RouterReply>> {
        let routed = self.routed.clone();
        let headers: Vec<(String, String)> = headers.into_iter().filter_map(|mut p| (p.len() == 2).then(|| (std::mem::take(&mut p[0]), std::mem::take(&mut p[1])))).collect();
        env.spawn_future(async move {
            let reply = routed.request(&method, &path, &headers, body, &ip).await.map_err(napi::Error::from_reason)?;
            Ok(RouterReply { status: u32::from(reply.status), headers: reply.headers.into_iter().map(|(k, v)| vec![k, v]).collect(), body: reply.body })
        })
    }
}

/// A running server. `stop` drains it: readiness answers 503, new connections stop, open requests finish.
#[napi]
pub struct AdminServer {
    server: Arc<Server>,
}

#[napi]
impl AdminServer {
    #[napi(getter)]
    pub fn address(&self) -> String {
        self.server.addr().to_string()
    }

    #[napi]
    pub fn stop<'env>(&self, env: &'env Env) -> napi::Result<PromiseRaw<'env, ()>> {
        let server = self.server.clone();
        env.spawn_future(async move { server.stop().await.map_err(napi::Error::from_reason) })
    }

    #[napi]
    pub fn wait<'env>(&self, env: &'env Env) -> napi::Result<PromiseRaw<'env, ()>> {
        let server = self.server.clone();
        env.spawn_future(async move { server.wait().await.map_err(napi::Error::from_reason) })
    }
}

/// The error of a wrong config or wrong settings: the text is the reason and the `code` property holds the code (`config.*` or `settings.*`).
fn admin_error(e: monorm_admin::AdminError) -> napi::Error<String> {
    napi::Error::new(e.code.to_string(), e.message)
}

/// An error that has no admin code keeps its text and gets a generic code.
fn status_error(e: napi::Error) -> napi::Error<String> {
    napi::Error::new("GenericFailure".to_string(), e.reason.to_string())
}

/// The `[admin]` settings of the project in `dir`, as JSON. Throws the text of a wrong setting, with its `code`.
#[napi]
pub fn admin_settings(dir: String) -> napi::Result<String, String> {
    let config = Config::load(std::path::Path::new(&dir), |name| std::env::var(name).ok()).map_err(admin_error)?;
    serde_json::to_string(&config).map_err(|e| napi::Error::new("settings.invalid_value".to_string(), e.to_string()))
}

/// The `user_model` setting of the project in `dir`, or `null`. Throws the text of a wrong setting, with its `code`.
#[napi]
pub fn user_model_setting(dir: String) -> napi::Result<Option<String>, String> {
    monorm_admin::config::user_model(std::path::Path::new(&dir)).map_err(admin_error)
}

/// The names that the glob `patterns` of `role` select, in the order of `names`. Throws the text of a wrong pattern, with its `code`.
#[napi]
pub fn admin_role_grants(patterns: Vec<String>, names: Vec<String>, role: String) -> napi::Result<Vec<String>, String> {
    monorm_admin::permissions::role_grants(&patterns, &names, &role).map_err(admin_error)
}

/// Plans the resources: throws the precise text of a wrong config, with its `code`.
#[napi]
pub fn admin_site(schema: &JsSchema, config_json: String) -> napi::Result<AdminSite, String> {
    let (site, handles) = Site::build_with_handles(schema.inner.clone(), &config_json).map_err(admin_error)?;
    Ok(AdminSite { site: Arc::new(site), handles })
}

/// The state of an `Admin` config: it refuses a wrong option, a duplicate and an unknown key when the call comes, and it builds the site.
#[napi]
pub struct AdminConfigBuilder {
    inner: monorm_admin::AdminConfigBuilder,
}

#[napi]
impl AdminConfigBuilder {
    /// `statementTimeout` is in seconds. `spelling` is `snake` or `camel`: the spelling of the option keys in the texts.
    #[napi(constructor)]
    pub fn new(options_json: String, statement_timeout: f64, roles_json: String, spelling: Option<String>) -> napi::Result<Self, String> {
        let spelling = if spelling.as_deref() == Some("camel") { monorm_admin::Spelling::Camel } else { monorm_admin::Spelling::Snake };
        let inner = monorm_admin::AdminConfigBuilder::new(&options_json, statement_timeout, &roles_json, spelling).map_err(admin_error)?;
        Ok(AdminConfigBuilder { inner })
    }

    #[napi]
    pub fn register(&mut self, model: String, keys: Vec<String>) -> napi::Result<(), String> {
        self.inner.register(&model, &keys).map_err(admin_error)
    }

    #[napi]
    pub fn package(&mut self, name: String, json: String) -> napi::Result<(), String> {
        self.inner.package(&name, &json).map_err(admin_error)
    }

    #[napi]
    pub fn route(&mut self, method: String, path: String, permission: Option<String>, callable: bool) -> napi::Result<(), String> {
        self.inner.route(&method, &path, permission.as_deref(), callable).map_err(admin_error)
    }

    #[napi]
    pub fn check_inline(model: String, save: String, style: String) -> napi::Result<(), String> {
        monorm_admin::AdminConfigBuilder::check_inline(&model, &save, &style, monorm_admin::Spelling::Snake).map_err(admin_error)
    }

    /// Plans the site from the state and `lateJson`. The builder keeps its state.
    #[napi]
    pub fn build(&self, schema: &JsSchema, late_json: String) -> napi::Result<AdminSite, String> {
        let (site, handles) = self.inner.build(schema.inner.clone(), &late_json).map_err(admin_error)?;
        Ok(AdminSite { site: Arc::new(site), handles })
    }
}

/// Writes one admin log row on `tx` (the connection when null) and returns its id; Rust builds the SQL.
#[napi(js_name = "adminLog")]
pub fn admin_log<'env>(env: &'env Env, engine: &Engine, entry_json: String, tx: Option<&Transaction>) -> napi::Result<PromiseRaw<'env, i64>> {
    let (conn, schema) = (engine.conn(tx), engine.schema.clone());
    env.spawn_future(async move {
        let entry: Value = serde_json::from_str(&entry_json).map_err(crate::query_err)?;
        monorm_admin::hostwrite::log_entry(&schema, conn.as_ref(), &entry).await.map_err(crate::query_err)
    })
}
