//! Signing in to a shared tool on the web through the user's browser: OAuth 2.1 as MCP servers
//! use it. The server says who signs its users in, we register there as an app, the user agrees in
//! the browser, and the code that the browser brings back buys the tokens.
//!
//! The browser comes back to the client, which may be on another machine; everything else
//! happens here. Tokens never leave the server.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

use crate::{
    forge::quote,
    http::{base64, encode},
    shared::{Fail, Refusal, curl, local_only, odd},
    store::now_ms,
};

const LIMIT: Duration = Duration::from_secs(20);

/// Who signs users in for an MCP server.
#[derive(Clone)]
pub struct Site {
    issuer: String,
    authorize: String,
    token: String,
    register: String,
    /// How we may prove who we are when we ask for tokens.
    methods: Vec<String>,
    scope: Option<String>,
    /// What the tokens are for.
    resource: String,
    /// It promises to say who it is when the browser comes back.
    names_itself: bool,
}

/// A sign-in that waits for the browser.
#[derive(Clone)]
pub struct Flow {
    site: Site,
    grant: Grant,
    redirect: String,
    verifier: String,
    state: String,
}

/// The tokens of a tool, and what it takes to renew them.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Grant {
    token_url: String,
    client_id: String,
    #[serde(default)]
    client_secret: Option<String>,
    /// The secret goes in a header, not in the form.
    #[serde(default)]
    basic: bool,
    resource: String,
    pub access: String,
    #[serde(default)]
    pub refresh: Option<String>,
    /// In milliseconds since 1970.
    #[serde(default)]
    pub expires: Option<i64>,
}

impl Grant {
    /// What is encrypted in the file.
    pub fn sealed(&mut self) -> impl Iterator<Item = &mut String> {
        let more = self.refresh.iter_mut().chain(&mut self.client_secret);
        more.chain([&mut self.access])
    }
}

/// `https://host` and `/path` of an address, without its query.
fn split(url: &str) -> (&str, &str) {
    let url = url.split(['?', '#']).next().unwrap_or_default();
    let host = url.find("://").map_or(0, |i| i + 3);
    let end = url[host..].find('/').map_or(url.len(), |i| host + i);
    (&url[..end], url[end..].trim_end_matches('/'))
}

/// Whether tokens for `resource` are meant for the server at `url`. A server must not get us to
/// ask for tokens that are good somewhere else.
fn covers(resource: &str, url: &str) -> bool {
    let ((a, dir), (b, path)) = (split(resource), split(url));
    let below = path.strip_prefix(dir);
    a.eq_ignore_ascii_case(b) && below.is_some_and(|p| p.is_empty() || p.starts_with('/'))
}

/// `name="value"` in a `WWW-Authenticate` header.
fn param<'a>(header: &'a str, name: &str) -> Option<&'a str> {
    let at = format!("{name}=\"");
    let starts = header.match_indices(&at).map(|(i, _)| i);
    let mut own = starts.filter(|i| *i == 0 || header[..*i].ends_with([' ', ',']));
    header[own.next()? + at.len()..].split('"').next()
}

async fn get(url: &str) -> Option<Value> {
    let answer = curl(vec![format!("url = {}", quote(url))], LIMIT).await;
    let answer = answer.ok().filter(|a| a.code == 200)?;
    answer.messages.into_iter().next()
}

fn text(v: &Value) -> Option<String> {
    v.as_str().map(str::to_owned)
}

fn list(v: &Value) -> Vec<String> {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(text)
        .collect()
}

/// How to sign in to the MCP server at `url`, which answered 401 with the header `wants`. `None`
/// when it has no sign-in that an app can use without being known there already.
pub async fn discover(url: &str, wants: Option<&str>) -> Option<Site> {
    let here = local_only(url);
    let safe = |u: &String| !odd(u) && (u.starts_with("https://") || here && local_only(u));
    let (origin, path) = split(url);
    let wants = wants.unwrap_or_default();
    let told = param(wants, "resource_metadata").map(str::to_owned);
    let known = format!("{origin}/.well-known/oauth-protected-resource");
    let places = told.map_or_else(|| vec![format!("{known}{path}"), known], |t| vec![t]);
    let mut about = Value::Null;
    for place in places.iter().filter(|p| safe(p)) {
        about = get(place).await.unwrap_or_default();
        if about.is_object() {
            break;
        }
    }
    let resource = text(&about["resource"]).unwrap_or_else(|| url.to_owned());
    if !covers(&resource, url) {
        return None;
    }
    // Servers from before that file existed sign users in themselves.
    let issuer = list(&about["authorization_servers"]).into_iter().next();
    let issuer = issuer.unwrap_or_else(|| origin.to_owned());
    if !safe(&issuer) {
        return None;
    }
    let (host, path) = split(&issuer);
    let mut places = vec![
        format!("{host}/.well-known/oauth-authorization-server{path}"),
        format!("{host}/.well-known/openid-configuration{path}"),
    ];
    if !path.is_empty() {
        places.push(format!("{host}{path}/.well-known/openid-configuration"));
    }
    let mut meta = Value::Null;
    for place in &places {
        let got = get(place).await.unwrap_or_default();
        let who = got["issuer"].as_str().unwrap_or_default();
        if who.trim_end_matches('/') == issuer.trim_end_matches('/') {
            meta = got;
            break;
        }
    }
    if !list(&meta["code_challenge_methods_supported"]).contains(&"S256".to_owned()) {
        return None;
    }
    let mut scopes = match param(wants, "scope") {
        Some(s) => s.split_whitespace().map(str::to_owned).collect(),
        None => list(&about["scopes_supported"]),
    };
    // Without it some give no token to renew the sign-in with.
    let offline = "offline_access".to_owned();
    if !scopes.is_empty()
        && !scopes.contains(&offline)
        && list(&meta["scopes_supported"]).contains(&offline)
    {
        scopes.push(offline);
    }
    let page = |name: &str| text(&meta[name]).filter(safe);
    Some(Site {
        authorize: page("authorization_endpoint")?,
        token: page("token_endpoint")?,
        register: page("registration_endpoint")?,
        methods: list(&meta["token_endpoint_auth_methods_supported"]),
        scope: (!scopes.is_empty()).then(|| scopes.join(" ")),
        names_itself: meta["authorization_response_iss_parameter_supported"] == true,
        issuer,
        resource,
    })
}

fn random() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

fn challenge(verifier: &str) -> String {
    let hash = base64(&Sha256::digest(verifier));
    hash.trim_end_matches('=')
        .replace('+', "-")
        .replace('/', "_")
}

fn form(fields: &[(&str, &str)]) -> String {
    let one = |(k, v): &(&str, &str)| format!("{k}={}", encode(v));
    fields.iter().map(one).collect::<Vec<_>>().join("&")
}

/// Register as an app that the browser comes back to at `redirect`: the sign-in, and the page to
/// open for it.
pub async fn begin(site: Site, redirect: &str) -> Result<(Flow, String), Fail> {
    let known = ["none", "client_secret_post", "client_secret_basic"];
    let method = known
        .into_iter()
        .find(|m| site.methods.iter().any(|s| s == m));
    let mut app = json!({
        "client_name": "Bunshn",
        "redirect_uris": [redirect],
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
        "token_endpoint_auth_method": method.unwrap_or("none"),
    });
    if let Some(scope) = &site.scope {
        app["scope"] = scope.as_str().into();
    }
    let cfg = vec![
        format!("url = {}", quote(&site.register)),
        "header = \"Content-Type: application/json\"".to_owned(),
        format!("data = {}", quote(&app.to_string())),
    ];
    let answer = curl(cfg, LIMIT).await?;
    let got = answer.messages.first().cloned().unwrap_or_default();
    let id = text(&got["client_id"]).filter(|_| (200..300).contains(&answer.code));
    let no = || Fail::Other("it does not let Bunshn sign you in; use a key instead".into());
    let client_id = id.ok_or_else(no)?;
    let method = got["token_endpoint_auth_method"].as_str().or(method);
    let flow = Flow {
        grant: Grant {
            token_url: site.token.clone(),
            client_id,
            client_secret: text(&got["client_secret"]).filter(|_| method != Some("none")),
            basic: method == Some("client_secret_basic"),
            resource: site.resource.clone(),
            ..Grant::default()
        },
        redirect: redirect.to_owned(),
        verifier: random() + &random(),
        state: random(),
        site,
    };
    let challenge = challenge(&flow.verifier);
    let mut fields = vec![
        ("response_type", "code"),
        ("client_id", flow.grant.client_id.as_str()),
        ("redirect_uri", redirect),
        ("code_challenge", &challenge),
        ("code_challenge_method", "S256"),
        ("state", &flow.state),
        ("resource", &flow.site.resource),
    ];
    if let Some(scope) = &flow.site.scope {
        fields.push(("scope", scope));
    }
    let page = &flow.site.authorize;
    let join = if page.contains('?') { '&' } else { '?' };
    let url = format!("{page}{join}{}", form(&fields));
    Ok((flow, url))
}

impl Flow {
    /// The browser came back: whether it is with the answer to this sign-in.
    pub fn is_answer(&self, state: &str, issuer: Option<&str>) -> bool {
        state == self.state
            && match issuer {
                Some(who) => who == self.site.issuer,
                None => !self.site.names_itself,
            }
    }

    pub async fn finish(self, code: &str) -> Result<Grant, Fail> {
        let fields = [
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", &self.redirect),
            ("code_verifier", &self.verifier),
        ];
        self.grant.ask(&fields).await
    }
}

impl Grant {
    /// `None` when only the user can sign in again.
    pub async fn renew(&self) -> Result<Grant, Fail> {
        let refresh = self
            .refresh
            .as_deref()
            .ok_or(Fail::SignIn(Refusal::default()))?;
        let fields = [("grant_type", "refresh_token"), ("refresh_token", refresh)];
        self.ask(&fields).await
    }

    async fn ask(&self, fields: &[(&str, &str)]) -> Result<Grant, Fail> {
        let mut fields = fields.to_vec();
        fields.push(("resource", &self.resource));
        let mut cfg = vec![format!("url = {}", quote(&self.token_url))];
        match &self.client_secret {
            Some(secret) if self.basic => {
                let both = format!("{}:{}", encode(&self.client_id), encode(secret));
                let both = format!("Authorization: Basic {}", base64(both.as_bytes()));
                cfg.push(format!("header = {}", quote(&both)));
            }
            secret => {
                fields.push(("client_id", &self.client_id));
                fields.extend(secret.iter().map(|s| ("client_secret", s.as_str())));
            }
        }
        cfg.push(format!("data = {}", quote(&form(&fields))));
        let answer = curl(cfg, LIMIT).await?;
        if answer.code >= 500 || answer.code == 429 {
            let why = format!("its sign-in answered HTTP {}", answer.code);
            return Err(Fail::Other(why));
        }
        let got = answer.messages.into_iter().next().unwrap_or_default();
        let access = text(&got["access_token"]).filter(|_| (200..300).contains(&answer.code));
        let life = &got["expires_in"];
        let life = life.as_i64().or_else(|| life.as_str()?.parse().ok());
        Ok(Grant {
            access: access.ok_or(Fail::SignIn(Refusal::default()))?,
            refresh: text(&got["refresh_token"]).or_else(|| self.refresh.clone()),
            expires: life.map(|s| now_ms().saturating_add(s.saturating_mul(1000))),
            ..self.clone()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_only_for_the_tool() {
        assert!(covers("https://a.com", "https://a.com/mcp"));
        assert!(covers("https://A.com/mcp/", "https://a.com/mcp?x=1"));
        assert!(!covers("https://a.com/mc", "https://a.com/mcp"));
        assert!(!covers("https://bank.com/mcp", "https://a.com/mcp"));
        assert!(!covers("https://a.com", "https://a.com.evil.com/mcp"));
    }

    #[test]
    fn reads_what_the_server_wants() {
        let h = r#"Bearer realm="OAuth", resource_metadata="https://x/y", scope="read write""#;
        assert_eq!(param(h, "resource_metadata"), Some("https://x/y"));
        assert_eq!(param(h, "scope"), Some("read write"));
        assert_eq!(param(h, "metadata"), None);
    }

    /// The example in RFC 7636.
    #[test]
    fn challenge_matches_the_standard() {
        assert_eq!(
            challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    /// Asks real servers how to sign in. Changes nothing there.
    #[tokio::test]
    #[ignore = "asks sites on the internet"]
    async fn real_sites_say_how_to_sign_in() {
        for (name, url) in bunshn_client::choices::KNOWN_TOOLS {
            // Complete, as when a tool starts: AWS answers a ping without a sign-in.
            let hello = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1"}}}"#;
            let body = format!("data = {}", quote(hello));
            let kind = "header = \"Content-Type: application/json\"";
            let cfg = vec![format!("url = {}", quote(url)), kind.into(), body];
            let answer = curl(cfg, LIMIT).await.ok().unwrap();
            assert_eq!(answer.code, 401, "{url}");
            let site = discover(url, answer.wants.as_deref()).await;
            println!(
                "{url}: {:?}",
                site.as_ref().map(|s| (&s.authorize, &s.scope, &s.methods))
            );
            assert_eq!(site.is_some(), name != "GitHub", "{url}");
        }
    }
}
