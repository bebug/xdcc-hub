//! Optional HTTP Basic authentication for the whole web interface (UI, API, SSE, file downloads).
//!
//! Configure `web_auth` in the config file; without it everything is open (the default, fine on
//! localhost). Basic auth sends the password with every request in clear text (base64 is no
//! encryption): use it on a network you trust, or put TLS in front.

use axum::extract::Request;
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use base64::Engine;
use serde::Deserialize;
use std::sync::Arc;
use std::time::Duration;

/// Login from the environment (`XDCC_HUB_WEB_USER`, default `xdcc`, and `XDCC_HUB_WEB_PASSWORD`), used when the
/// config file has no `web_auth` section: lets a container image be protected without editing a file.
/// No password (or an empty one) means no login.
pub fn from_env(user: Option<&str>, password: Option<&str>) -> Option<WebAuthConfig> {
    let password = password.filter(|p| !p.is_empty())?;
    Some(WebAuthConfig {
        user: user.filter(|u| !u.is_empty()).unwrap_or("xdcc").to_string(),
        password: Some(password.to_string()),
        password_env: None,
    })
}

/// `web_auth` section of the config.
#[derive(Clone, Deserialize)]
pub struct WebAuthConfig {
    pub user: String,
    /// The password itself ...
    #[serde(default)]
    pub password: Option<String>,
    /// ... or the name of an environment variable that holds it (keeps it out of the file).
    #[serde(default)]
    pub password_env: Option<String>,
}

// never print the password (the whole config is `Debug`)
impl std::fmt::Debug for WebAuthConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WebAuthConfig")
            .field("user", &self.user)
            .field("password", &self.password.as_ref().map(|_| "<hidden>"))
            .field("password_env", &self.password_env)
            .finish()
    }
}

impl WebAuthConfig {
    /// Structural checks that do not need the environment.
    pub fn validate(&self) -> Result<(), String> {
        if self.user.is_empty() || self.user.contains([':', '\r', '\n', '\0']) {
            return Err("web_auth.user must be non-empty and must not contain ':'".into());
        }
        match (&self.password, &self.password_env) {
            (Some(p), None) if p.is_empty() => Err("web_auth.password must not be empty".into()),
            (Some(p), None) if p.contains(['\r', '\n', '\0']) => {
                Err("web_auth.password must be a single line".into())
            }
            (Some(_), None) => Ok(()),
            (None, Some(e)) if !e.is_empty() => Ok(()),
            (None, Some(_)) => Err("web_auth.password_env must not be empty".into()),
            (Some(_), Some(_)) => {
                Err("web_auth: use either password or password_env, not both".into())
            }
            (None, None) => Err("web_auth needs password or password_env".into()),
        }
    }

    /// The credentials to enforce (reads `password_env` now).
    pub fn resolve(&self) -> Result<Credentials, String> {
        self.validate()?;
        let password = match (&self.password, &self.password_env) {
            (Some(p), _) => p.clone(),
            (None, Some(var)) => std::env::var(var)
                .ok()
                .filter(|v| !v.is_empty())
                .ok_or_else(|| {
                    format!("web_auth.password_env: environment variable {var} is not set or empty")
                })?,
            (None, None) => unreachable!("validated"),
        };
        Ok(Credentials {
            user: self.user.clone(),
            password,
        })
    }
}

#[derive(Clone)]
pub struct Credentials {
    user: String,
    password: String,
}

/// Compare without stopping at the first difference (no timing side channel on the secret).
fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    let mut diff = a.len() ^ b.len();
    for i in 0..a.len().max(b.len()) {
        diff |= usize::from(a.get(i).copied().unwrap_or(0) ^ b.get(i).copied().unwrap_or(1));
    }
    diff == 0
}

impl Credentials {
    pub fn new(user: &str, password: &str) -> Self {
        Self {
            user: user.into(),
            password: password.into(),
        }
    }

    /// Does an `Authorization` header value carry these credentials?
    pub fn accepts(&self, header_value: Option<&str>) -> bool {
        let Some(v) = header_value else { return false };
        let Some((scheme, b64)) = v.trim().split_once(' ') else {
            return false;
        };
        if !scheme.eq_ignore_ascii_case("basic") {
            return false;
        }
        let Ok(raw) = base64::engine::general_purpose::STANDARD.decode(b64.trim()) else {
            return false;
        };
        let Some(i) = raw.iter().position(|&b| b == b':') else {
            return false;
        };
        let (user, pass) = (&raw[..i], &raw[i + 1..]);
        // evaluate both before combining, so a wrong user name does not answer faster
        let u = ct_eq(user, self.user.as_bytes());
        let p = ct_eq(pass, self.password.as_bytes());
        u & p
    }
}

/// Paths that stay open: a liveness probe without any data.
fn is_public(path: &str) -> bool {
    path == "/api/health"
}

/// Middleware: 401 + `WWW-Authenticate` (browsers then show their login dialog) unless the request
/// carries valid credentials. A failed attempt is answered after a short delay.
pub async fn require(creds: Arc<Credentials>, req: Request, next: Next) -> Response {
    if is_public(req.uri().path())
        || creds.accepts(
            req.headers()
                .get(header::AUTHORIZATION)
                .and_then(|v| v.to_str().ok()),
        )
    {
        return next.run(req).await;
    }
    // slows brute forcing (a request without any header, e.g. the first page load, is not delayed)
    if req.headers().contains_key(header::AUTHORIZATION) {
        tokio::time::sleep(Duration::from_millis(700)).await;
        tracing::warn!("web login failed");
    }
    let mut res = (StatusCode::UNAUTHORIZED, "authentication required").into_response();
    res.headers_mut().insert(
        header::WWW_AUTHENTICATE,
        HeaderValue::from_static("Basic realm=\"xdcc-hub\", charset=\"UTF-8\""),
    );
    res
}

/// Put the login in front of `app` (apply before `api::harden` so 401s get the security headers too).
pub fn protect(app: axum::Router, creds: Credentials) -> axum::Router {
    let creds = Arc::new(creds);
    app.layer(axum::middleware::from_fn(move |req, next| {
        require(Arc::clone(&creds), req, next)
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::routing::get;
    use tower::ServiceExt;

    fn basic(user: &str, pass: &str) -> String {
        format!(
            "Basic {}",
            base64::engine::general_purpose::STANDARD.encode(format!("{user}:{pass}"))
        )
    }

    #[test]
    fn credentials_are_checked_exactly() {
        let c = Credentials::new("florian", "s3cret:with:colons");
        assert!(
            c.accepts(Some(&basic("florian", "s3cret:with:colons"))),
            "password may contain ':'"
        );
        assert!(c.accepts(Some(
            &basic("florian", "s3cret:with:colons").replace("Basic", "basic")
        )));
        for bad in [
            basic("florian", "s3cret"),
            basic("Florian", "s3cret:with:colons"),
            basic("florian", ""),
            basic("", "s3cret:with:colons"),
            basic("florian", "s3cret:with:colonsX"),
            "Basic".to_string(),
            "Basic !!!notbase64".to_string(),
            "Bearer abc".to_string(),
            format!(
                "Basic {}",
                base64::engine::general_purpose::STANDARD.encode("nocolon")
            ),
        ] {
            assert!(!c.accepts(Some(&bad)), "{bad}");
        }
        assert!(!c.accepts(None));
    }

    #[test]
    fn constant_time_compare() {
        assert!(ct_eq(b"abc", b"abc"));
        assert!(!ct_eq(b"abc", b"abd"));
        assert!(!ct_eq(b"abc", b"abcd"));
        assert!(!ct_eq(b"", b"a"));
        assert!(ct_eq(b"", b""));
    }

    #[test]
    fn config_validation_and_env_password() {
        let ok = |u: &str, p: Option<&str>, e: Option<&str>| WebAuthConfig {
            user: u.into(),
            password: p.map(Into::into),
            password_env: e.map(Into::into),
        };
        assert!(ok("a", Some("x"), None).validate().is_ok());
        assert!(ok("a", None, Some("VAR")).validate().is_ok());
        for bad in [
            ok("", Some("x"), None),
            ok("a:b", Some("x"), None),
            ok("a", Some(""), None),
            ok("a", Some("x\ny"), None),
            ok("a", None, None),
            ok("a", Some("x"), Some("VAR")),
            ok("a", None, Some("")),
        ] {
            assert!(bad.validate().is_err(), "{bad:?}");
        }
        // password_env: read at start, a missing variable is an error
        assert!(
            ok("a", None, Some("XDCC_TEST_PW_SURELY_UNSET"))
                .resolve()
                .is_err()
        );
        // SAFETY: test-only, unique variable name
        unsafe { std::env::set_var("XDCC_TEST_PW_SET", "from-env") };
        let c = ok("a", None, Some("XDCC_TEST_PW_SET")).resolve().unwrap();
        assert!(c.accepts(Some(&basic("a", "from-env"))));
        // the password never shows up in Debug output
        let dbg = format!("{:?}", ok("a", Some("topsecret"), None));
        assert!(
            !dbg.contains("topsecret") && dbg.contains("<hidden>"),
            "{dbg}"
        );
    }

    #[tokio::test]
    async fn middleware_protects_everything_except_health() {
        let app = protect(
            axum::Router::new()
                .route("/api/health", get(|| async { "ok" }))
                .route("/api/secret", get(|| async { "data" }))
                .fallback(|| async { "ui" }),
            Credentials::new("u", "pw"),
        );
        let call = |uri: &'static str, auth: Option<String>| {
            let app = app.clone();
            async move {
                let mut r = Request::get(uri);
                if let Some(a) = auth {
                    r = r.header(header::AUTHORIZATION, a);
                }
                app.oneshot(r.body(Body::empty()).unwrap()).await.unwrap()
            }
        };
        // no credentials: 401 with the challenge that makes browsers ask
        for uri in ["/api/secret", "/", "/anything.js", "/api/downloads/1/file"] {
            let r = call(uri, None).await;
            assert_eq!(r.status(), StatusCode::UNAUTHORIZED, "{uri}");
            assert!(
                r.headers()[header::WWW_AUTHENTICATE]
                    .to_str()
                    .unwrap()
                    .starts_with("Basic realm=")
            );
        }
        // wrong credentials: 401 (after the brute-force delay)
        let t = std::time::Instant::now();
        assert_eq!(
            call("/api/secret", Some(basic("u", "nope"))).await.status(),
            StatusCode::UNAUTHORIZED
        );
        assert!(
            t.elapsed() >= Duration::from_millis(600),
            "failed logins are delayed"
        );
        // right credentials pass everywhere
        for uri in ["/api/secret", "/", "/anything.js"] {
            assert_eq!(
                call(uri, Some(basic("u", "pw"))).await.status(),
                StatusCode::OK,
                "{uri}"
            );
        }
        // the liveness probe stays open
        assert_eq!(call("/api/health", None).await.status(), StatusCode::OK);
    }

    #[test]
    fn login_from_the_environment() {
        assert!(from_env(Some("me"), None).is_none());
        assert!(
            from_env(None, Some("")).is_none(),
            "an empty password is no login"
        );
        let c = from_env(None, Some("s3cret")).unwrap();
        assert_eq!(
            (c.user.as_str(), c.password.as_deref()),
            ("xdcc", Some("s3cret"))
        );
        assert_eq!(from_env(Some("bob"), Some("x")).unwrap().user, "bob");
        assert_eq!(from_env(Some(""), Some("x")).unwrap().user, "xdcc");
        assert!(
            from_env(Some("a:b"), Some("x")).unwrap().resolve().is_err(),
            "the same checks as for the config file"
        );
        assert!(
            from_env(None, Some("line\nbreak"))
                .unwrap()
                .resolve()
                .is_err()
        );
    }
}
