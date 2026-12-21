//! Public clients. The verifier, exact issuer and endpoints travel together
//! in a single encrypted record, never in the callback or the agent's process.
use super::*;
use crate::net::{json_response, Network};
use url::Url;

#[derive(Serialize, Deserialize)]
pub struct Pending {
    verifier: String,
    redirect: String,
    pub(crate) issuer: String,
    require_iss: bool,
    client: String,
    token: String,
    revoke: Option<String>,
    resource: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    resource_indicator: Option<String>,
    scopes: Vec<String>,
    expires: i64,
}
#[derive(Serialize, Deserialize)]
pub struct Grant {
    pub access: String,
    // Rotation does not necessarily invalidate the former access token.
    // Keep any still usable credentials within the same encrypted record.
    #[serde(default)]
    prior_access: Vec<(String, Option<i64>)>,
    refresh: Option<String>,
    pub expires: Option<i64>,
    pub scopes: Vec<String>,
    client: String,
    token: String,
    revoke: Option<String>,
    pub resource: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    resource_indicator: Option<String>,
    #[serde(default)]
    issuer: String,
}

fn field<'a>(v: &'a Value, key: &str) -> Result<&'a str> {
    v[key]
        .as_str()
        .filter(|v| !v.is_empty())
        .ok_or_else(Error::upstream)
}
fn strings(v: &Value) -> Vec<String> {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|x| x.as_str().map(str::to_owned))
        .collect()
}
fn well_known(url: &Url, kind: &str) -> String {
    format!(
        "{}/.well-known/{}{}",
        url.origin().ascii_serialization(),
        kind,
        if kind == "oauth-protected-resource" && url.path() != "/" {
            url.path()
        } else {
            url.path().trim_end_matches('/')
        }
    )
}
/// Verifies that the `resource` advertised in protected resource metadata
/// matches the configured endpoint URL or is an origin-identical path-segment
/// prefix of it (for example `https://mcp.exa.ai` for `https://mcp.exa.ai/mcp`).
pub(crate) fn resource_matches(advertised: &Url, endpoint: &Url) -> bool {
    if advertised.scheme() != endpoint.scheme()
        || advertised.host() != endpoint.host()
        || advertised.port_or_known_default() != endpoint.port_or_known_default()
        || advertised.query().is_some()
        || advertised.fragment().is_some()
    {
        return false;
    }
    let adv_path = advertised.path().trim_end_matches('/');
    let ep_path = endpoint.path().trim_end_matches('/');
    if adv_path == ep_path || adv_path.is_empty() {
        return true;
    }
    ep_path
        .strip_prefix(adv_path)
        .is_some_and(|rest| rest.starts_with('/'))
}

async fn discover(
    net: Network,
    config: &Config,
    policy: &Policy,
) -> Result<(Value, Vec<String>, String)> {
    let resource = net.url(&config.url)?;
    let probe = net
        .client(&config.url)
        .await?
        .post(&config.url)
        .header("Accept", "application/json, text/event-stream")
        .header("MCP-Protocol-Version", crate::mcp::MODERN)
        .header("Mcp-Method", "tools/list")
        .json(&crate::mcp::probe())
        .send()
        .await?;
    let challenge = if probe.status() == 401 {
        crate::challenge::bearer(probe.headers())?
    } else {
        Default::default()
    };
    let known = well_known(&resource, "oauth-protected-resource");
    let root = format!(
        "{}/.well-known/oauth-protected-resource",
        resource.origin().ascii_serialization()
    );
    let prm = if let Some(url) = challenge.metadata {
        policy.allow_url(&url)?;
        net.document(&url).await?
    } else {
        match net.document(&known).await {
            Ok(v) => v,
            Err(_) if known != root => net.document(&root).await?,
            Err(e) => return Err(e),
        }
    };
    let advertised = field(&prm, "resource")?;
    let advertised_url = net.url(advertised)?;
    if !resource_matches(&advertised_url, &resource) {
        return Err(Error::upstream_reason(
            "protected resource metadata resource does not match endpoint",
        ));
    }
    let scopes = if let Some(challenge) = challenge.scope {
        let mut required = config.scopes.clone();
        for scope in challenge.split_ascii_whitespace() {
            if !required.iter().any(|s| s == scope) {
                required.push(scope.to_owned());
            }
        }
        required
    } else if !config.scopes.is_empty() {
        config.scopes.clone()
    } else {
        strings(&prm["scopes_supported"])
    };
    let servers = prm["authorization_servers"]
        .as_array()
        .ok_or_else(Error::upstream)?;
    let issuer = match config.issuer.as_deref() {
        Some(expected) if servers.iter().any(|v| v.as_str() == Some(expected)) => expected,
        Some(_) => return Err(Error::Issuer),
        None => servers
            .first()
            .and_then(Value::as_str)
            .ok_or_else(Error::upstream)?,
    };
    policy.allow_url(issuer)?;
    let url = net.url(issuer)?;
    if url.query().is_some() {
        return Err(Error::upstream());
    }
    let mut docs = vec![
        well_known(&url, "oauth-authorization-server"),
        well_known(&url, "openid-configuration"),
        format!(
            "{}/.well-known/openid-configuration",
            issuer.trim_end_matches('/')
        ),
    ];
    docs.dedup();
    for endpoint in docs {
        let Ok(doc) = net.document(&endpoint).await else {
            continue;
        };
        if field(&doc, "issuer")? != issuer
            || !strings(&doc["code_challenge_methods_supported"])
                .iter()
                .any(|s| s == "S256")
        {
            return Err(Error::upstream());
        }
        return Ok((doc, scopes, advertised.to_owned()));
    }
    Err(Error::upstream())
}
pub(crate) fn valid_redirect(raw: &str) -> bool {
    if raw == "pod://connector-callback" {
        return true;
    }
    let Ok(url) = Url::parse(raw) else {
        return false;
    };
    url.port().is_some_and(|port| {
        port != 0 && raw == format!("http://127.0.0.1:{port}/connector-callback")
    })
}
impl Pending {
    pub async fn begin(
        net: Network,
        config: &Config,
        policy: &Policy,
        redirect: &str,
        state: &str,
    ) -> Result<(Self, String)> {
        if !valid_redirect(redirect) {
            return Err(Error::Invalid);
        }
        let (doc, scopes, advertised_resource) = discover(net, config, policy).await?;
        let mut auth = net.url(field(&doc, "authorization_endpoint")?)?;
        if auth.query_pairs().any(|(name, _)| {
            matches!(
                &*name,
                "state"
                    | "scope"
                    | "client_id"
                    | "redirect_uri"
                    | "resource"
                    | "response_type"
                    | "code_challenge"
                    | "code_challenge_method"
            )
        }) {
            return Err(Error::upstream());
        }
        policy.allow_url(auth.as_str())?;
        net.client(auth.as_str()).await?;
        let token = field(&doc, "token_endpoint")?.to_string();
        policy.allow_url(&token)?;
        net.client(&token).await?;
        let revoke = doc["revocation_endpoint"].as_str().map(str::to_owned);
        if let Some(url) = &revoke {
            policy.allow_url(url)?;
            net.client(url).await?;
        }
        let client = if let Some(id) = &config.client_id {
            id.clone()
        } else {
            let endpoint = field(&doc, "registration_endpoint").map_err(|_| Error::Registration)?;
            policy.allow_url(endpoint)?;
            let registration = json!({
                "client_name":"Pod", "application_type":"native","redirect_uris":[redirect],
                "grant_types":["authorization_code","refresh_token"],"response_types":["code"],
                "token_endpoint_auth_method":"none"
            });
            let registered = json_response(
                net.client(endpoint)
                    .await?
                    .post(endpoint)
                    .json(&registration)
                    .send()
                    .await?,
            )
            .await
            .map_err(|_| Error::Registration)?;
            if registered["token_endpoint_auth_method"]
                .as_str()
                .is_some_and(|m| m != "none")
            {
                return Err(Error::Registration);
            }
            field(&registered, "client_id")
                .map_err(|_| Error::Registration)?
                .to_string()
        };
        let verifier = random()?;
        let challenge = digest(verifier.as_bytes());
        auth.query_pairs_mut().extend_pairs([
            ("response_type", "code"),
            ("client_id", &client),
            ("redirect_uri", redirect),
            ("state", state),
            ("resource", &advertised_resource),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
        ]);
        if !scopes.is_empty() {
            auth.query_pairs_mut()
                .append_pair("scope", &scopes.join(" "));
        }
        let resource_indicator = (advertised_resource != config.url).then_some(advertised_resource);
        Ok((
            Self {
                verifier,
                redirect: redirect.into(),
                client,
                token,
                revoke,
                scopes,
                resource: config.url.clone(),
                resource_indicator,
                issuer: field(&doc, "issuer")?.to_string(),
                require_iss: doc["authorization_response_iss_parameter_supported"] == true,
                expires: now() + 600,
            },
            auth.into(),
        ))
    }
    fn oauth_resource(&self) -> &str {
        self.resource_indicator
            .as_deref()
            .unwrap_or(&self.resource)
    }
    pub async fn exchange(self, net: Network, policy: &Policy, body: &Value) -> Result<Grant> {
        policy.allow_url(&self.resource)?;
        policy.allow_url(&self.token)?;
        if self.expires <= now()
            || (self.require_iss || body.get("iss").is_some())
                && body["iss"].as_str() != Some(&self.issuer)
        {
            return Err(Error::Forbidden);
        }
        let code = body["code"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or(Error::Invalid)?;
        let oauth_resource = self.oauth_resource().to_owned();
        let form = [
            ("grant_type", "authorization_code"),
            ("code", code),
            ("code_verifier", &self.verifier),
            ("redirect_uri", &self.redirect),
            ("client_id", &self.client),
            ("resource", oauth_resource.as_str()),
        ];
        let response = json_response(
            net.client(&self.token)
                .await?
                .post(&self.token)
                .form(&form)
                .send()
                .await?,
        )
        .await?;
        let mut grant = Grant {
            access: String::new(),
            prior_access: Vec::new(),
            refresh: None,
            scopes: self.scopes,
            expires: None,
            client: self.client,
            token: self.token,
            revoke: self.revoke,
            resource: self.resource,
            resource_indicator: self.resource_indicator,
            issuer: self.issuer,
        };
        grant.update(response)?;
        Ok(grant)
    }
}
impl Grant {
    fn update(&mut self, v: Value) -> Result<()> {
        if !field(&v, "token_type")?.eq_ignore_ascii_case("Bearer") {
            return Err(Error::upstream());
        }
        let bearer = field(&v, "access_token")?;
        if !bearer
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._~+/=".contains(&b))
        {
            return Err(Error::upstream());
        }
        self.prior_access
            .retain(|(token, expiry)| token != bearer && expiry.is_none_or(|t| t > now()));
        if !self.access.is_empty()
            && self.access != bearer
            && self.expires.is_none_or(|t| t > now())
        {
            self.prior_access
                .push((std::mem::take(&mut self.access), self.expires));
        }
        self.access = bearer.into();
        if let Some(refresh) = v["refresh_token"].as_str().filter(|s| !s.is_empty()) {
            self.refresh = Some(refresh.into());
        }
        self.expires = match v.get("expires_in") {
            None => None,
            Some(t) => Some(
                t.as_i64()
                    .filter(|n| *n >= 0)
                    .and_then(|n| now().checked_add(n))
                    .ok_or_else(Error::upstream)?,
            ),
        };
        if let Some(scope) = v["scope"].as_str() {
            self.scopes = scope.split_ascii_whitespace().map(str::to_owned).collect();
        }
        if self.scopes.iter().any(|s| self.contains_secret(s)) {
            return Err(Error::upstream());
        }
        Ok(())
    }
    pub fn oauth_resource(&self) -> &str {
        self.resource_indicator
            .as_deref()
            .unwrap_or(&self.resource)
    }
    pub fn contains_secret(&self, text: &str) -> bool {
        (!self.access.is_empty() && text.contains(&self.access))
            || self
                .refresh
                .as_ref()
                .is_some_and(|t| !t.is_empty() && text.contains(t))
            || self
                .prior_access
                .iter()
                .any(|(t, _)| !t.is_empty() && text.contains(t))
    }
    pub fn redact(&self, text: &str) -> String {
        let mut out = text.to_owned();
        if !self.access.is_empty() {
            out = out.replace(&self.access, "[redacted]");
        }
        if let Some(refresh) = self.refresh.as_deref().filter(|t| !t.is_empty()) {
            out = out.replace(refresh, "[redacted]");
        }
        for (old, _) in &self.prior_access {
            if !old.is_empty() {
                out = out.replace(old, "[redacted]");
            }
        }
        out
    }
    pub fn usable(&self) -> bool {
        self.refresh.is_some() || self.expires.is_none_or(|t| t > now())
    }
    pub fn needs_refresh(&self) -> bool {
        let margin = if self.refresh.is_some() { 15 } else { 0 };
        self.expires.is_some_and(|t| t <= now() + margin)
    }
    pub async fn refresh(&mut self, net: Network, policy: &Policy) -> Result<()> {
        policy.allow_url(&self.token)?;
        let refresh = self.refresh.as_deref().ok_or(Error::Reconnect)?;
        let form = [
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh),
            ("client_id", &self.client),
            ("resource", self.oauth_resource()),
        ];
        let r = net
            .client(&self.token)
            .await?
            .post(&self.token)
            .form(&form)
            .send()
            .await?;
        if r.status() == 400 || r.status() == 401 {
            return Err(Error::Reconnect);
        }
        self.update(json_response(r).await?)
    }
    pub fn can_revoke(&self) -> bool {
        self.revoke.is_some()
    }
    pub async fn revoke(&mut self, net: Network) -> Result<bool> {
        let endpoint = self.revoke.as_deref().ok_or_else(Error::upstream)?;
        let client = net.client(endpoint).await?;
        let send = async |hint: &str, token: &str| {
            client
                .post(endpoint)
                .form(&[
                    ("token", token),
                    ("client_id", &self.client),
                    ("token_type_hint", hint),
                ])
                .send()
                .await
                .is_ok_and(|r| r.status().is_success())
        };
        let (refresh, access) = tokio::join!(
            async {
                match self.refresh.as_ref() {
                    Some(token) => send("refresh_token", token).await,
                    None => true,
                }
            },
            async { self.access.is_empty() || send("access_token", &self.access).await }
        );
        if refresh {
            self.refresh = None;
        }
        if access {
            self.access.clear();
        }
        let mut remaining = Vec::new();
        for (old, expires) in self.prior_access.drain(..) {
            if expires.is_none_or(|t| t > now()) && !send("access_token", &old).await {
                remaining.push((old, expires));
            }
        }
        self.prior_access = remaining;
        Ok(refresh && access && self.prior_access.is_empty())
    }
}
