//! Built-in service definitions and safe destination computation.
//! This module decides where a real key can be sent, so the destination is always pinned to the host in the service definition.

use http::header::{AUTHORIZATION, HeaderName, HeaderValue};
use http::{HeaderMap, Method};
use thiserror::Error;
use url::Url;
use zeroize::Zeroizing;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthStyle {
    /// `Authorization: Bearer {key}`
    Bearer,
    /// `{name}: {key}`
    Header(&'static str),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckSpec {
    pub method: Method,
    pub path: &'static str,
}

#[derive(Debug, Clone)]
pub struct ServiceDef {
    pub id: &'static str,
    pub upstream: Url,
    pub auth: AuthStyle,
    pub check: CheckSpec,
    pub issue_page: &'static str,
    pub key_env: &'static str,
    pub base_env: &'static str,
    pub base_suffix: &'static str,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum RouteError {
    #[error("path not allowed")]
    BadPath,
    #[error("destination leaves the service host")]
    HostMismatch,
}

fn hex(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn percent_decode(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2]))
        {
            out.push(h * 16 + l);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    out
}

/// Checks whether a once-decoded result is safe.
fn decoded_is_safe(bytes: &[u8]) -> bool {
    if bytes.iter().any(|&c| c < 0x20 || c == 0x7f || c == b'\\') {
        return false;
    }
    let Ok(s) = std::str::from_utf8(bytes) else {
        return false;
    };
    !s.starts_with("//") && s.split('/').all(|seg| seg != "..")
}

fn validate_rest_path(rest_path: &str) -> Result<(), RouteError> {
    if !rest_path.starts_with('/') || rest_path.starts_with("//") {
        return Err(RouteError::BadPath);
    }
    let lower = rest_path.to_ascii_lowercase();
    // Rejects encoded `/` and `\` (including double encoding).
    if ["%2f", "%5c", "%252f", "%255c"]
        .iter()
        .any(|p| lower.contains(p))
    {
        return Err(RouteError::BadPath);
    }
    // Checks the raw, once-decoded and twice-decoded forms.
    let once = percent_decode(rest_path);
    let twice = percent_decode(&String::from_utf8_lossy(&once));
    if [rest_path.as_bytes(), &once, &twice]
        .iter()
        .all(|b| decoded_is_safe(b))
    {
        Ok(())
    } else {
        Err(RouteError::BadPath)
    }
}

impl ServiceDef {
    pub fn with_upstream(mut self, upstream: Url) -> ServiceDef {
        self.upstream = upstream;
        self
    }

    fn auth_header_name(&self) -> HeaderName {
        match self.auth {
            AuthStyle::Bearer => AUTHORIZATION,
            AuthStyle::Header(n) => HeaderName::from_static(n),
        }
    }

    /// Extracts the value from the service's auth location.
    pub fn extract_token(&self, headers: &HeaderMap) -> Option<String> {
        let v = headers.get(self.auth_header_name())?.to_str().ok()?.trim();
        let token = match self.auth {
            AuthStyle::Bearer => {
                let (scheme, rest) = v.split_once(char::is_whitespace)?;
                if !(scheme.eq_ignore_ascii_case("bearer") || scheme.eq_ignore_ascii_case("token"))
                {
                    return None;
                }
                rest.trim()
            }
            AuthStyle::Header(_) => v,
        };
        (!token.is_empty()).then(|| token.to_string())
    }

    /// The auth header value `apply_key` sends, or `None` if the key cannot be a header value.
    fn auth_value(&self, key: &str) -> Option<HeaderValue> {
        let value = Zeroizing::new(match self.auth {
            AuthStyle::Bearer => format!("Bearer {key}"),
            AuthStyle::Header(_) => key.to_string(),
        });
        let mut v = HeaderValue::from_str(&value).ok()?;
        v.set_sensitive(true);
        Some(v)
    }

    /// Whether `apply_key` can send this key (no line breaks or other bytes invalid in a header value).
    pub fn header_value_ok(&self, key: &str) -> bool {
        self.auth_value(key).is_some()
    }

    /// Removes all incoming auth headers and sets the real key.
    /// If the key contains characters that are invalid in a header value, no auth header is set (the key is never used elsewhere).
    /// `add` and `rotate` refuse such keys, so this only happens to keys stored before that check.
    pub fn apply_key(&self, headers: &mut HeaderMap, key: &str) {
        headers.remove(AUTHORIZATION);
        headers.remove("x-api-key");
        if let Some(v) = self.auth_value(key) {
            headers.insert(self.auth_header_name(), v);
        }
    }

    /// Extra headers to send with key check requests.
    pub fn check_headers(&self) -> HeaderMap {
        let mut h = HeaderMap::new();
        if self.id == "anthropic" {
            h.insert("anthropic-version", HeaderValue::from_static("2023-06-01"));
        }
        h
    }

    pub fn upstream_url(&self, rest_path: &str, query: Option<&str>) -> Result<Url, RouteError> {
        validate_rest_path(rest_path)?;
        let mut url = self.upstream.clone();
        url.set_path(rest_path);
        url.set_query(query);
        url.set_fragment(None);
        let same = url.scheme() == self.upstream.scheme()
            && url.host_str() == self.upstream.host_str()
            && url.port_or_known_default() == self.upstream.port_or_known_default()
            && url.username().is_empty()
            && url.password().is_none();
        if same {
            Ok(url)
        } else {
            Err(RouteError::HostMismatch)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn def(
    id: &'static str,
    upstream: &str,
    auth: AuthStyle,
    method: Method,
    check_path: &'static str,
    issue_page: &'static str,
    key_env: &'static str,
    base_env: &'static str,
    base_suffix: &'static str,
) -> ServiceDef {
    ServiceDef {
        id,
        upstream: Url::parse(upstream).expect("built-in upstream URL"),
        auth,
        check: CheckSpec {
            method,
            path: check_path,
        },
        issue_page,
        key_env,
        base_env,
        base_suffix,
    }
}

pub fn builtin(id: &str) -> Option<ServiceDef> {
    use AuthStyle::*;
    Some(match id {
        "openai" => def(
            "openai",
            "https://api.openai.com",
            Bearer,
            Method::GET,
            "/v1/models",
            "https://platform.openai.com/api-keys",
            "OPENAI_API_KEY",
            "OPENAI_BASE_URL",
            "/v1",
        ),
        "anthropic" => def(
            "anthropic",
            "https://api.anthropic.com",
            Header("x-api-key"),
            Method::GET,
            "/v1/models",
            "https://console.anthropic.com/settings/keys",
            "ANTHROPIC_API_KEY",
            "ANTHROPIC_BASE_URL",
            "",
        ),
        "github" => def(
            "github",
            "https://api.github.com",
            Bearer,
            Method::GET,
            "/user",
            "https://github.com/settings/tokens",
            "GITHUB_TOKEN",
            "GITHUB_API_URL",
            "",
        ),
        "stripe" => def(
            "stripe",
            "https://api.stripe.com",
            Bearer,
            Method::GET,
            "/v1/balance",
            "https://dashboard.stripe.com/apikeys",
            "STRIPE_SECRET_KEY",
            "STRIPE_API_BASE",
            "",
        ),
        "slack" => def(
            "slack",
            "https://slack.com",
            Bearer,
            Method::POST,
            "/api/auth.test",
            "https://api.slack.com/apps",
            "SLACK_BOT_TOKEN",
            "SLACK_API_URL",
            "/api",
        ),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use http::header::{AUTHORIZATION, HeaderValue};

    #[test]
    fn routes_openai_path() {
        let s = builtin("openai").unwrap();
        assert_eq!(
            s.upstream_url("/v1/chat/completions", Some("a=1"))
                .unwrap()
                .as_str(),
            "https://api.openai.com/v1/chat/completions?a=1"
        );
    }

    #[test]
    fn upstream_url_never_leaves_service_host() {
        let s = builtin("openai").unwrap();
        for p in [
            "//evil.com/x",
            "/../github/user",
            "@evil.com/",
            "/%2e%2e/x",
            "/v1/../../x",
            "\\evil.com",
            "/%2E%2E/x",
            "/%252e%252e/x",
            "/a%2fb",
            "/a%5cb",
            "/a\r\nb",
            "/a%00b",
            "",
            "v1/x",
            "/.%2e/x",
            "/%2f/evil.com",
        ] {
            if let Ok(u) = s.upstream_url(p, None) {
                assert_eq!(u.host_str(), Some("api.openai.com"), "{p}");
            }
        }
    }

    #[test]
    fn dangerous_paths_are_rejected() {
        let s = builtin("openai").unwrap();
        for p in [
            "//evil.com/x",
            "/../x",
            "@evil.com/",
            "/%2e%2e/x",
            "/v1/../../x",
            "\\evil.com",
            "/%252e%252e/x",
            "/a%2Fb",
            "/a\\b",
            "/a%0ab",
            "",
            "v1/x",
        ] {
            assert!(s.upstream_url(p, None).is_err(), "{p}");
        }
        assert!(s.upstream_url("/v1/files/a..b", None).is_ok());
        assert!(s.upstream_url("/v1/models/gpt%2D4", None).is_ok());
    }

    #[test]
    fn query_cannot_change_destination() {
        let s = builtin("openai").unwrap();
        let u = s
            .upstream_url("/v1/x", Some("u=@evil.com&a=b#frag"))
            .unwrap();
        assert_eq!(u.host_str(), Some("api.openai.com"));
        assert_eq!(u.path(), "/v1/x");
    }

    #[test]
    fn extracts_and_replaces_bearer() {
        let s = builtin("openai").unwrap();
        let mut h = HeaderMap::new();
        h.insert(AUTHORIZATION, HeaderValue::from_static("bearer   aw_ph_x "));
        assert_eq!(s.extract_token(&h).as_deref(), Some("aw_ph_x"));
        s.apply_key(&mut h, "sk-real");
        assert_eq!(h.get(AUTHORIZATION).unwrap(), "Bearer sk-real");
        assert_eq!(h.get_all(AUTHORIZATION).iter().count(), 1);
    }

    #[test]
    fn github_accepts_token_scheme() {
        let s = builtin("github").unwrap();
        let mut h = HeaderMap::new();
        h.insert(AUTHORIZATION, HeaderValue::from_static("token aw_ph_x"));
        assert_eq!(s.extract_token(&h).as_deref(), Some("aw_ph_x"));
        h.insert(AUTHORIZATION, HeaderValue::from_static("TOKEN aw_ph_x"));
        assert_eq!(s.extract_token(&h).as_deref(), Some("aw_ph_x"));
        s.apply_key(&mut h, "ghp_real");
        assert_eq!(h.get(AUTHORIZATION).unwrap(), "Bearer ghp_real");
    }

    #[test]
    fn empty_or_wrong_scheme_yields_none() {
        let s = builtin("openai").unwrap();
        let mut h = HeaderMap::new();
        assert_eq!(s.extract_token(&h), None);
        h.insert(AUTHORIZATION, HeaderValue::from_static("Bearer   "));
        assert_eq!(s.extract_token(&h), None);
        h.insert(AUTHORIZATION, HeaderValue::from_static("Basic abc"));
        assert_eq!(s.extract_token(&h), None);
    }

    #[test]
    fn anthropic_uses_x_api_key() {
        let s = builtin("anthropic").unwrap();
        let mut h = HeaderMap::new();
        h.insert("X-Api-Key", HeaderValue::from_static("aw_ph_y"));
        assert_eq!(s.extract_token(&h).as_deref(), Some("aw_ph_y"));
        s.apply_key(&mut h, "sk-ant-real");
        assert_eq!(h.get("x-api-key").unwrap(), "sk-ant-real");
        assert!(h.get(AUTHORIZATION).is_none());
        assert_eq!(
            s.check_headers().get("anthropic-version").unwrap(),
            "2023-06-01"
        );
    }

    #[test]
    fn apply_key_removes_other_auth_headers() {
        let mut h = HeaderMap::new();
        h.insert(AUTHORIZATION, HeaderValue::from_static("Bearer aw_ph_x"));
        h.insert("x-api-key", HeaderValue::from_static("aw_ph_x"));
        builtin("openai").unwrap().apply_key(&mut h, "k");
        assert_eq!(h.get(AUTHORIZATION).unwrap(), "Bearer k");
        assert!(h.get("x-api-key").is_none());

        let mut h = HeaderMap::new();
        h.insert(AUTHORIZATION, HeaderValue::from_static("Bearer aw_ph_x"));
        h.insert("x-api-key", HeaderValue::from_static("aw_ph_x"));
        builtin("anthropic").unwrap().apply_key(&mut h, "k");
        assert_eq!(h.get("x-api-key").unwrap(), "k");
        assert!(h.get(AUTHORIZATION).is_none());
    }

    #[test]
    fn header_value_ok_rejects_unsendable_keys() {
        for id in ["openai", "anthropic"] {
            let s = builtin(id).unwrap();
            assert!(s.header_value_ok("sk-abc123"), "{id}");
            assert!(!s.header_value_ok("sk-abc\ndef"), "{id}");
            assert!(!s.header_value_ok("sk-abc\rdef"), "{id}");
            assert!(!s.header_value_ok("sk-abc\0def"), "{id}");
        }
    }

    #[test]
    fn builtin_table() {
        assert!(builtin("nope").is_none());
        let s = builtin("slack").unwrap();
        assert_eq!(s.upstream.as_str(), "https://slack.com/");
        assert_eq!(s.check.method, Method::POST);
        assert_eq!(s.check.path, "/api/auth.test");
        assert_eq!(s.base_suffix, "/api");
        for id in ["openai", "anthropic", "github", "stripe", "slack"] {
            assert_eq!(builtin(id).unwrap().id, id);
        }
    }

    #[test]
    fn with_upstream_overrides_destination() {
        let s = builtin("openai")
            .unwrap()
            .with_upstream(Url::parse("http://127.0.0.1:9/").unwrap());
        assert_eq!(
            s.upstream_url("/v1/x", None).unwrap().as_str(),
            "http://127.0.0.1:9/v1/x"
        );
    }
}
