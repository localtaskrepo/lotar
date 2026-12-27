//! Auth profile resolution and the HTTP client shared by both providers.
use crate::utils::time::Rfc3339;

use super::*;
use std::cell::OnceCell;

#[derive(Clone)]
pub(super) struct AuthContext {
    pub(super) provider: SyncProvider,
    pub(super) api_base: String,
    pub(super) auth_header: Option<String>,
    pub(super) user_agent: String,
}

pub(super) struct SyncClient {
    pub(super) agent: ureq::Agent,
    pub(super) auth: AuthContext,
    /// The HTTP status and message of the rate limit this run hit.
    limit: OnceCell<(u16, String)>,
}

impl SyncClient {
    pub(super) fn new(auth: AuthContext) -> Self {
        Self {
            agent: ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(30))).http_status_as_error(false).build().into(),
            auth,
            limit: OnceCell::new(),
        }
    }

    /// The rate limit this run hit. From then on every request gets this error
    /// without being sent.
    pub(super) fn rate_limit(&self) -> Option<LoTaRError> {
        self.limit.get().map(|(_, message)| LoTaRError::ValidationError(message.clone()))
    }
}

pub(super) fn build_auth_context(
    remote: &SyncRemoteConfig,
    profile_name: &str,
    profile: &SyncAuthProfile,
    warnings: &mut Vec<String>,
) -> LoTaRResult<AuthContext> {
    let provider = profile.provider.unwrap_or(remote.provider);

    if profile.provider.is_some() && provider != remote.provider {
        warnings.push(format!("Auth profile '{}' provider does not match remote provider", profile_name));
    }

    let method = profile
        .method
        .as_deref()
        .unwrap_or(match provider {
            SyncProvider::Jira => "basic",
            SyncProvider::Github => "token",
        })
        .trim()
        .to_ascii_lowercase();

    let api_base = match provider {
        SyncProvider::Jira => profile
            .api_url
            .as_deref()
            .or(profile.base_url.as_deref())
            .map(strip_trailing_slash)
            .ok_or_else(|| LoTaRError::ValidationError(format!("Auth profile '{}' must set api_url or base_url", profile_name)))?,
        SyncProvider::Github => profile.api_url.as_deref().map(strip_trailing_slash).unwrap_or_else(|| "https://api.github.com".to_string()),
    };

    let auth_header = match method.as_str() {
        "basic" => {
            let email_env = profile.email_env.as_deref().ok_or_else(|| {
                LoTaRError::ValidationError(format!("Auth profile '{}' must set email_env (env var name or literal) for basic auth", profile_name))
            })?;
            let token_env = profile.token_env.as_deref().ok_or_else(|| {
                LoTaRError::ValidationError(format!("Auth profile '{}' must set token_env (env var name or literal) for basic auth", profile_name))
            })?;
            let email = resolve_auth_value(email_env, profile_name, "email")?;
            let token = resolve_auth_value(token_env, profile_name, "token")?;
            let raw = format!("{}:{}", email, token);
            Some(format!("Basic {}", BASE64_STANDARD.encode(raw.as_bytes())))
        }
        "bearer" | "token" | "pat" => {
            let token_env = profile
                .token_env
                .as_deref()
                .ok_or_else(|| LoTaRError::ValidationError(format!("Auth profile '{}' must set token_env (env var name or literal)", profile_name)))?;
            let token = resolve_auth_value(token_env, profile_name, "token")?;
            Some(format!("Bearer {}", token))
        }
        other => {
            return Err(LoTaRError::ValidationError(format!("Unsupported auth method '{}'", other)));
        }
    };

    Ok(AuthContext { provider, api_base, auth_header, user_agent: "lotar".to_string() })
}

pub(super) fn resolve_auth_value(name_or_value: &str, profile_name: &str, label: &str) -> LoTaRResult<String> {
    let trimmed = name_or_value.trim();
    if trimmed.is_empty() {
        return Err(LoTaRError::ValidationError(format!("Auth profile '{}' {} value is empty", profile_name, label)));
    }

    let (resolved, source) = match env::var(trimmed) {
        Ok(value) => {
            let resolved = value.trim();
            if resolved.is_empty() {
                return Err(LoTaRError::ValidationError(format!("Environment variable '{}' is empty", trimmed)));
            }
            (resolved.to_string(), format!("${trimmed}"))
        }
        // A value shaped like a variable name (`LOTAR_GITHUB_TOKEN`) is never
        // a real token or email: sending it would only earn a 401 (DEV-300).
        Err(_) if looks_like_env_var(trimmed) => {
            return Err(LoTaRError::ValidationError(format!(
                "Environment variable '{}' is not set (auth profile '{}' {}); export it, or put the {} itself in the profile",
                trimmed, profile_name, label, label
            )));
        }
        Err(_) => (trimmed.to_string(), "the profile".to_string()),
    };
    // Tokens and emails are printable ASCII without spaces. Anything else
    // (a token wrapped onto two lines in quotes, curly quotes, a zero-width
    // space) reaches the server changed and earns a bare 401 (DEV-848).
    // The error says where, never the value.
    if let Some((index, ch)) = resolved.chars().enumerate().find(|(_, ch)| !ch.is_ascii_graphic()) {
        let kind = match ch {
            ' ' => "a space".to_string(),
            c if c.is_ascii_control() => "a control character".to_string(),
            c => format!("U+{:04X}", c as u32),
        };
        return Err(LoTaRError::ValidationError(format!(
            "Auth profile '{}' {} in {} holds {} at character {}; it must be one line of plain ASCII: remove line breaks, spaces, curly quotes and invisible characters",
            profile_name,
            label,
            source,
            kind,
            index + 1
        )));
    }
    Ok(resolved)
}

pub(super) fn looks_like_env_var(value: &str) -> bool {
    !value.is_empty() && value.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
}

pub(super) fn strip_trailing_slash(raw: &str) -> String {
    raw.trim_end_matches('/').to_string()
}

pub(super) fn request_with_headers<B>(client: &SyncClient, req: ureq::RequestBuilder<B>) -> ureq::RequestBuilder<B> {
    let mut req = req.header("Accept", "application/json");
    req = req.header("Content-Type", "application/json");
    req = req.header("User-Agent", &client.auth.user_agent);
    if client.auth.provider == SyncProvider::Github {
        req = req.header("Accept", "application/vnd.github+json");
        req = req.header("X-GitHub-Api-Version", "2022-11-28");
    }
    if let Some(auth) = client.auth.auth_header.as_ref() {
        req = req.header("Authorization", auth);
    }
    req
}

/// A failed request, with the HTTP status when the remote answered with an error.
#[derive(Debug)]
pub(super) struct RequestError {
    status: Option<u16>,
    pub(super) error: LoTaRError,
}

impl RequestError {
    /// The remote turned the request down, so it certainly changed nothing.
    /// Any other failure, such as a timeout or a 5xx, leaves that open.
    pub(super) fn refused(&self) -> bool {
        matches!(self.status, Some(400 | 401 | 403 | 404 | 410 | 422 | 429))
    }
}

impl From<LoTaRError> for RequestError {
    fn from(error: LoTaRError) -> Self {
        Self { status: None, error }
    }
}

pub(super) fn send_json_request(client: &SyncClient, req: ureq::RequestBuilder<ureq::typestate::WithBody>, body: Option<JsonValue>) -> LoTaRResult<JsonValue> {
    send_request(client, req, body).map_err(|failure| failure.error)
}

/// [`send_json_request`] for callers that need to know whether the remote refused the request.
pub(super) fn send_request(
    client: &SyncClient,
    req: ureq::RequestBuilder<ureq::typestate::WithBody>,
    body: Option<JsonValue>,
) -> Result<JsonValue, RequestError> {
    if let Some((status, message)) = client.limit.get() {
        return Err(RequestError { status: Some(*status), error: LoTaRError::ValidationError(message.clone()) });
    }
    let req = request_with_headers(client, req);
    let mut resp = match body {
        Some(payload) => req.send_json(payload),
        None => req.send_empty(),
    }
    .map_err(|e| LoTaRError::ValidationError(format!("Remote API request failed: {}", e)))?;

    let code = resp.status().as_u16();
    if code >= 400 {
        let header = |name: &str| resp.headers().get(name).and_then(|v| v.to_str().ok()).map(str::to_string);
        let retry_after = header("retry-after");
        let remaining = header("x-ratelimit-remaining");
        let reset = header("x-ratelimit-reset");
        let payload = resp.body_mut().read_to_string().unwrap_or_else(|_| String::new());
        // Rate limits say when to try again instead of a bare HTTP error
        // (DEV-286).
        let limited =
            code == 429 || (code == 403 && (remaining.as_deref() == Some("0") || retry_after.is_some() || payload.to_ascii_lowercase().contains("rate limit")));
        if limited {
            let when = retry_after
                .and_then(|s| s.trim().parse::<u64>().ok())
                .map(|secs| format!("retry in {secs} s"))
                .or_else(|| {
                    reset
                        .and_then(|s| s.trim().parse::<i64>().ok())
                        .and_then(|ts| jiff::Timestamp::from_second(ts).ok())
                        .map(|at| format!("the limit resets at {}", at.to_rfc3339()))
                })
                .unwrap_or_else(|| "retry later".to_string());
            let message = format!("Remote API rate limit reached (HTTP {code}); {when}. Nothing after this point was synced.");
            let (status, message) = client.limit.get_or_init(|| (code, message));
            return Err(RequestError { status: Some(*status), error: LoTaRError::ValidationError(message.clone()) });
        }
        let message = payload.trim();
        let detail = if message.is_empty() { format!("Remote API error (HTTP {})", code) } else { format!("Remote API error (HTTP {}): {}", code, message) };
        return Err(RequestError { status: Some(code), error: LoTaRError::ValidationError(detail) });
    }

    Ok(parse_json_response(resp.body_mut())?)
}

pub(super) fn parse_json_response(body: &mut ureq::Body) -> LoTaRResult<JsonValue> {
    let payload = body.read_to_string().map_err(|e| LoTaRError::SerializationError(format!("Failed to read response body: {}", e)))?;
    if payload.trim().is_empty() {
        return Ok(JsonValue::Null);
    }
    serde_json::from_str(&payload).map_err(|e| LoTaRError::SerializationError(format!("Invalid JSON response: {}", e)))
}
