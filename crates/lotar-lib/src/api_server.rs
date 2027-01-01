use std::collections::HashMap;

/// The request header that names the author of a write a CLI or MCP process
/// sends to the running instance (DEV-1030); headers arrive lowercased.
pub const CALLER_HEADER: &str = "x-lotar-actor";

/// The request header with the identity of the agent job a write comes from
/// ([`crate::services::job_identity`]). It beats [`CALLER_HEADER`].
pub const JOB_IDENTITY_HEADER: &str = "x-lotar-job-identity";

/// The request header that shows a person typed the command the write comes from.
pub const PERSON_HEADER: &str = "x-lotar-person";

/// The request header with the key of a service in `server.trusted_services`.
pub const SERVICE_HEADER: &str = "x-lotar-service-key";

/// The request header of a forwarded create whose `project` is the prefix the
/// sender chose, such as its default project's: the instance uses it as it is
/// instead of looking it up as a name (DEV-1940).
pub const PROJECT_PREFIX_HEADER: &str = "x-lotar-project-prefix";

/// The request header that carries one of the sender's agent-job variables
/// ([`crate::job_env::JOB_VARS`]), so the instance knows a write is
/// part of a job's lifecycle (DEV-1030): `LOTAR_AGENT_JOB_ID` travels as
/// `x-lotar-agent-job-id`.
pub fn job_header(var: &str) -> String {
    format!("x-{}", var.to_lowercase().replace('_', "-"))
}

#[derive(Clone, Debug)]
pub struct HttpRequest {
    pub method: String,
    pub path: String,
    pub query: HashMap<String, String>,
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
}

#[derive(Clone, Debug)]
pub struct HttpResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

type HandlerFn = dyn Fn(&HttpRequest) -> HttpResponse + Send + Sync + 'static;

struct ApiHandler {
    /// The query parameters a read takes; `None` where any name may come.
    params: Option<&'static [&'static str]>,
    callback: Box<HandlerFn>,
}

struct ApiPrefixHandler {
    method: String,
    prefix: String,
    template: String,
    handler: ApiHandler,
}

pub struct ApiServer {
    // Key is normalized "METHOD path"
    handlers: HashMap<String, ApiHandler>,
    prefix_handlers: Vec<ApiPrefixHandler>,
}

/// Who a write comes from, as far as its request proves it (DEV-2516).
#[expect(dead_code, reason = "held until the write is done")]
enum Writer {
    Job(crate::services::job_identity::CallerGuard),
    Person(crate::utils::job_identity::Guard),
    Service(crate::utils::job_identity::Guard),
    Unknown(crate::utils::job_identity::Guard),
}

impl Writer {
    fn of(req: &HttpRequest) -> Self {
        use crate::services::job_identity;
        if let Some(token) = req.headers.get(JOB_IDENTITY_HEADER) {
            let tasks_dir = crate::routes::request_tasks_dir().unwrap_or_default();
            return Self::Job(job_identity::act_as(Some(job_identity::verify(token, &tasks_dir))));
        }
        if let Some(key) = req.headers.get(SERVICE_HEADER)
            && let Some(service) = crate::routes::request_tasks_dir().and_then(|dir| crate::services::trusted_services::service_of(key, &dir))
        {
            return Self::Service(crate::utils::job_identity::act_as_service(service));
        }
        let person = req.headers.get(PERSON_HEADER).is_some_and(|key| job_identity::is_person_key(key))
            || (!req.headers.contains_key(CALLER_HEADER) && crate::web_server::security::from_own_page(&req.headers));
        if person { Self::Person(crate::utils::job_identity::act_as_person()) } else { Self::Unknown(crate::utils::job_identity::own_work()) }
    }
}

impl Default for ApiServer {
    fn default() -> Self {
        Self::new()
    }
}

impl ApiServer {
    pub fn new() -> Self {
        Self { handlers: HashMap::new(), prefix_handlers: Vec::new() }
    }

    pub fn register_handler<F>(&mut self, method: &str, path: &str, callback: F)
    where
        F: Fn(&HttpRequest) -> HttpResponse + Send + Sync + 'static,
    {
        self.handlers.insert(Self::normalize_key(method, path), ApiHandler { params: None, callback: Box::new(callback) });
    }

    /// Register a GET that takes only the query parameters `params`:
    /// [`Self::check_params`] refuses any other.
    pub fn register_read<F>(&mut self, path: &str, params: &'static [&'static str], callback: F)
    where
        F: Fn(&HttpRequest) -> HttpResponse + Send + Sync + 'static,
    {
        self.handlers.insert(Self::normalize_key("GET", path), ApiHandler { params: Some(params), callback: Box::new(callback) });
    }

    /// Register a prefix-matching [`Self::register_read`] using the route's OpenAPI-style
    /// TEMPLATE (e.g. `/api/attachments/h/{hash}/{filename}`). The
    /// dispatch prefix is derived from the template's static head (up to
    /// the first `{`), and the full template is kept so route
    /// introspection (`registered_routes`) surfaces the same shape the
    /// spec documents — prefix handlers are part of the public contract,
    /// not hidden from it.
    pub fn register_prefix_read<F>(&mut self, template: &str, params: &'static [&'static str], callback: F)
    where
        F: Fn(&HttpRequest) -> HttpResponse + Send + Sync + 'static,
    {
        let normalized_template = template.trim_end_matches('/').to_lowercase();
        let prefix = normalized_template.split_once('{').map(|(head, _)| head).unwrap_or(&normalized_template).trim_end_matches('/');
        self.prefix_handlers.push(ApiPrefixHandler {
            method: "GET".to_string(),
            prefix: prefix.to_string(),
            template: normalized_template.clone(),
            handler: ApiHandler { params: Some(params), callback: Box::new(callback) },
        });
    }

    pub fn handle_request(&self, req: &HttpRequest) -> HttpResponse {
        // Archived tasks are read-only unless the request is forced (DEV-4).
        let _archived_writes = crate::storage::operations::allow_archived_writes(
            req.query.get("force_archived").is_some_and(|value| matches!(value.as_str(), "true" | "1" | "yes")),
        );
        // A CLI or MCP process that writes through this server names its author (DEV-1030).
        let _caller = crate::utils::identity::act_as_caller(req.headers.get(CALLER_HEADER).map(String::as_str));
        // A forwarded write is part of its sender's job, if any, not of this
        // process's: the job variables come from the request only.
        let job: HashMap<String, String> =
            crate::job_env::JOB_VARS.iter().filter_map(|var| req.headers.get(&job_header(var)).map(|value| ((*var).to_string(), value.clone()))).collect();
        let _job = (req.headers.contains_key(CALLER_HEADER) || !job.is_empty()).then(|| crate::job_env::act_in_caller_job(job));
        // The sender inferred status, type and tags from its own branch and
        // folder; the instance's checkout says nothing about them (DEV-1171).
        let _inference = req.headers.contains_key(CALLER_HEADER).then(crate::utils::task_intel::InferencePaused::new);
        if req.method.eq_ignore_ascii_case("GET") {
            return self.dispatch(req);
        }
        let _writer = Writer::of(req);
        if let Err(refusal) = crate::services::job_actions::check_request(&req.method, &req.path) {
            return crate::routes::refused(refusal);
        }
        let (mut response, changes) = crate::rule_changes::collect(|| self.dispatch(req));
        if !changes.is_empty()
            && let Ok(serde_json::Value::Object(mut answer)) = serde_json::from_slice(&response.body)
        {
            // Next to `data` or `error`: a refused request may have run rules first (DEV-1779).
            answer.insert(crate::rule_changes::KEY.to_string(), serde_json::json!(changes));
            if let Ok(body) = serde_json::to_vec(&answer) {
                response.body = body;
            }
        }
        response
    }

    /// The 400 for a query parameter the read doesn't take. A hub asks before
    /// it picks the folder, whose errors would hide the misspelled name.
    pub(crate) fn check_params(&self, req: &HttpRequest) -> Result<(), HttpResponse> {
        self.find(req).and_then(|handler| handler.params).map_or(Ok(()), |params| crate::routes::known_params(&req.query, params))
    }

    fn find(&self, req: &HttpRequest) -> Option<&ApiHandler> {
        self.handlers.get(&Self::normalize_key(&req.method, &req.path)).or_else(|| {
            let path = req.path.trim_end_matches('/').to_lowercase();
            self.prefix_handlers
                .iter()
                .find(|route| route.method.eq_ignore_ascii_case(&req.method) && (path == route.prefix || path.starts_with(&format!("{}/", route.prefix))))
                .map(|route| &route.handler)
        })
    }

    fn dispatch(&self, req: &HttpRequest) -> HttpResponse {
        if let Some(handler) = self.find(req) {
            if let Err(response) = self.check_params(req) {
                return response;
            }
            (handler.callback)(req)
        } else {
            let path = req.path.trim_end_matches('/').to_lowercase();
            let method = req.method.to_uppercase();
            // A known path asked with another method is a 405 naming the
            // methods it takes, not a 404 (DEV-276).
            let allowed: Vec<String> = self
                .handlers
                .keys()
                .filter_map(|key| key.split_once(' '))
                .filter(|(_, route)| *route == path)
                .map(|(m, _)| m.to_string())
                .chain(self.prefix_handlers.iter().filter(|h| path == h.prefix || path.starts_with(&format!("{}/", h.prefix))).map(|h| h.method.clone()))
                .collect::<std::collections::BTreeSet<_>>()
                .into_iter()
                .collect();
            if !allowed.is_empty() {
                let allow = allowed.join(", ");
                return HttpResponse {
                    status: 405,
                    headers: vec![("Content-Type".into(), "application/json".into()), ("Allow".into(), allow.clone())],
                    body: serde_json::to_vec(&serde_json::json!({
                        "error": {
                            "code": "METHOD_NOT_ALLOWED",
                            "message": format!("{} is not allowed here; use {}", method, allow)
                        }
                    }))
                    .unwrap_or_default(),
                };
            }
            HttpResponse {
                status: 404,
                headers: vec![("Content-Type".into(), "application/json".into())],
                body: b"{\"error\":{\"code\":\"NOT_FOUND\",\"message\":\"Route not found\"}}".to_vec(),
            }
        }
    }

    fn normalize_key(method: &str, path: &str) -> String {
        let p = path.trim_end_matches('/').to_lowercase();
        format!("{} {}", method.to_uppercase(), p)
    }

    /// All registered routes as sorted `(METHOD, path)` pairs: exact-match
    /// routes plus prefix handlers represented by their full templates.
    /// Used by the OpenAPI contract test to keep `docs/openapi.json` in
    /// sync with the actual server surface, prefix routes included.
    pub fn registered_routes(&self) -> Vec<(String, String)> {
        let mut routes: Vec<(String, String)> = self
            .handlers
            .keys()
            .map(|key| {
                let (method, path) = key.split_once(' ').unwrap_or((key, ""));
                (method.to_string(), path.to_string())
            })
            .chain(self.prefix_handlers.iter().map(|handler| (handler.method.clone(), handler.template.clone())))
            .collect();
        routes.sort();
        routes.dedup();
        routes
    }
}
