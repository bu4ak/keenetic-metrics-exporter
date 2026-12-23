//! NDW4 interactive login for routers that require it.
//! Protocol: https://github.com/Eralde/rci-tools/blob/master/docs/AUTH.md
#[cfg(test)]
mod tests;

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use argon2::{Algorithm, Argon2, Params, Version};
use base64::prelude::{BASE64_STANDARD as B64, Engine};
use hmac::{KeyInit, Mac, SimpleHmac};
use reqwest::{Client, Response, StatusCode, Url, header::WWW_AUTHENTICATE};
use serde_json::{Value, json};
use sha3::{Digest, Sha3_512};
use tokio::sync::Mutex;
use zeroize::Zeroizing;

type Result<T> = std::result::Result<T, &'static str>;

pub struct Session {
    origin: Url,
    user: String,
    password: Zeroizing<String>,
    state: Mutex<State>,
}

struct State {
    client: Option<Arc<Client>>,
    retry_at: Instant,
}

fn origin(url: &str) -> Result<Url> {
    let url = Url::parse(url).map_err(|_| "invalid KEENETIC_URL")?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("use the local router URL without a path, credentials or query string");
    }
    Ok(url)
}

fn http_client() -> Result<Client> {
    Client::builder()
        .no_proxy()
        .cookie_store(true)
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .build()
        .map_err(|_| "HTTP client setup failed")
}

// Only the one-shot installer check probes /auth. The service uses a pinned protocol.
pub async fn detect(url: &str) -> Result<&'static str> {
    let mut auth = origin(url)?;
    auth.set_path("/auth");
    let response = http_client()?
        .get(auth)
        .timeout(Duration::from_secs(8))
        .send()
        .await
        .map_err(|_| "cannot reach /auth, check the router URL and HTTPS certificate")?;
    if response.status().is_redirection() {
        return Err("router redirected /auth, use the final local URL and port");
    }
    protocol(&response)
}

impl Session {
    pub fn new(url: &str, user: String, password: String) -> Result<Self> {
        if user.is_empty() {
            return Err("empty KEENETIC_USER");
        }
        Ok(Self {
            origin: origin(url)?,
            user,
            password: Zeroizing::new(password),
            state: Mutex::new(State {
                client: None,
                retry_at: Instant::now(),
            }),
        })
    }

    // All collectors share one login. Never retry a rejected password per collector.
    async fn client(&self, expired: Option<&Arc<Client>>) -> Result<Arc<Client>> {
        let mut state = self.state.lock().await;
        if let Some(client) = &state.client
            && !expired.is_some_and(|old| Arc::ptr_eq(old, client))
        {
            return Ok(client.clone());
        }
        state.client = None;
        if Instant::now() < state.retry_at {
            return Err("login on cooldown");
        }
        state.retry_at = Instant::now() + Duration::from_secs(10);
        let client = Arc::new(self.login().await.inspect_err(|_| {
            state.retry_at = Instant::now() + Duration::from_secs(300);
        })?);
        state.client = Some(client.clone());
        Ok(client)
    }

    pub async fn read(&self, path: &str, query: &[(&str, &str)]) -> Result<Value> {
        let client = self.client(None).await?;
        let mut url = self.origin.clone();
        url.set_path(&format!("/rci/{path}"));
        let get = |client: &Client| client.get(url.clone()).query(query).send();
        let mut response = get(&client).await.map_err(|_| "RCI transport error")?;
        if response.status() == StatusCode::UNAUTHORIZED {
            let fresh = self.client(Some(&client)).await?;
            response = get(&fresh).await.map_err(|_| "RCI transport error")?;
        }
        if matches!(
            response.status(),
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN
        ) {
            return Err("RCI access denied, check web interface permissions");
        }
        if response.status() != StatusCode::OK {
            return Err("RCI request failed");
        }
        response.json().await.map_err(|_| "invalid RCI JSON")
    }

    async fn login(&self) -> Result<Client> {
        let client = http_client()?;
        let mut auth = self.origin.clone();
        auth.set_path("/auth");
        let response = client
            .get(auth.clone())
            .send()
            .await
            .map_err(|_| "auth transport error")?;
        // Never forward a proof to an arbitrary endpoint advertised by the server.
        if protocol(&response)? != "ndw4" {
            return Err("NDW4 not advertised at /auth");
        }
        let post = async |data: Value| {
            client
                .post(auth.clone())
                .json(&data)
                .send()
                .await
                .map_err(|_| "NDW4 transport error")
        };
        let mut random = [0; 16];
        getrandom::fill(&mut random).map_err(|_| "nonce generation failed")?;
        let first = B64.encode(random);
        let challenge = reply(post(json!({"login":self.user, "nonce":first})).await?)?;
        let nonce = challenge["nonce"]
            .as_str()
            .ok_or("missing nonce")?
            .to_owned();
        let user = self.user.clone();
        let password = self.password.clone();
        let keys =
            tokio::task::spawn_blocking(move || Keys::derive(&user, &password, &first, &challenge))
                .await
                .map_err(|_| "key derivation interrupted")??;
        let proof = keys.proof(&keys.message);
        let signed = reply(post(json!({"login":self.user, "nonce":nonce, "proof":proof})).await?)?;
        let signature = signed["signature"]
            .as_str()
            .ok_or("missing server signature")?;
        let proof = keys.confirm(signature)?;
        let result =
            post(json!({"login":self.user, "nonce":nonce, "signature-proof":proof})).await?;
        if result.status() != StatusCode::OK {
            return Err("NDW4 login rejected");
        }
        if result.headers().contains_key("x-ndm-data") {
            reply(result)?;
        }
        Ok(client)
    }
}

fn protocol(response: &Response) -> Result<&'static str> {
    const UNKNOWN: &str = "unrecognized /auth response, use the local Keenetic web interface URL";
    if response.status() != StatusCode::UNAUTHORIZED {
        return Err(UNKNOWN);
    }
    // Modern routers also send the legacy challenge. Never downgrade a malformed NDW4 offer.
    let headers = response.headers();
    for header in headers.get_all(WWW_AUTHENTICATE) {
        for part in header.to_str().map_err(|_| UNKNOWN)?.split(',') {
            let mut fields = part.split_ascii_whitespace();
            let scheme = fields.next().unwrap_or_default().to_ascii_lowercase();
            if scheme == "x-ndw4-interactive" && fields.any(|f| f == r#"endpoint="/auth""#) {
                return Ok("ndw4");
            }
            if scheme.starts_with("x-ndw4") {
                return Err(UNKNOWN);
            }
        }
    }
    if ["x-ndm-realm", "x-ndm-challenge"]
        .iter()
        .all(|key| headers.get(*key).is_some_and(|h| !h.is_empty()))
    {
        return Ok("ndw2");
    }
    Err(UNKNOWN)
}

fn reply(response: Response) -> Result<Value> {
    if !matches!(response.status(), StatusCode::UNAUTHORIZED | StatusCode::OK) {
        return Err("unexpected NDW4 status");
    }
    let raw = response
        .headers()
        .get("x-ndm-data")
        .ok_or("missing NDW4 reply")?;
    let data = B64
        .decode(raw.as_bytes())
        .map_err(|_| "invalid NDW4 data")?;
    let value: Value = serde_json::from_slice(&data).map_err(|_| "invalid NDW4 JSON")?;
    if ["e", "error"]
        .iter()
        .any(|k| !value[k].is_null() && value[k] != "")
    {
        return Err("NDW4 login rejected");
    }
    Ok(value)
}

fn mac(key: &[u8], data: &str) -> SimpleHmac<Sha3_512> {
    let mut mac = SimpleHmac::new_from_slice(key).expect("HMAC accepts any key length");
    mac.update(data.as_bytes());
    mac
}

struct Keys {
    message: String,
    client: Zeroizing<[u8; 64]>,
    server: Zeroizing<[u8; 64]>,
}

impl Keys {
    fn derive(user: &str, password: &str, first: &str, challenge: &Value) -> Result<Self> {
        let nonce = challenge["nonce"].as_str().ok_or("missing nonce")?;
        if !nonce.starts_with(first) || nonce.len() <= first.len() {
            return Err("invalid server nonce");
        }
        let salt = challenge["salt"].as_str().ok_or("missing salt")?;
        let bytes: [u8; 16] = B64
            .decode(salt)
            .ok()
            .and_then(|b| b.try_into().ok())
            .ok_or("invalid salt")?;
        let cost = |field: &str, range: std::ops::RangeInclusive<u32>| {
            let raw = &challenge[field];
            let text = raw
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| raw.to_string());
            let n = text
                .parse::<u32>()
                .ok()
                .filter(|n| range.contains(n))
                .ok_or("invalid NDW4 cost")?;
            Ok::<_, &'static str>((text, n))
        };
        let (iter, t) = cost("iter", 1..=64)?;
        let (mem, m) = cost("memcost", 8..=262144)?;
        let params = Params::new(m, t, 1, Some(64)).map_err(|_| "unsupported NDW4 parameters")?;
        let mut key = Zeroizing::new([0; 64]);
        Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
            .hash_password_into(password.as_bytes(), &bytes, key.as_mut())
            .map_err(|_| "NDW4 key derivation failed")?;
        let derive =
            |label| Zeroizing::new(mac(key.as_ref(), label).finalize().into_bytes().into());
        Ok(Self {
            message: format!(
                "login1={user},nonce1={first};iter2={iter},memcost2={mem},nonce2={nonce},salt2={salt};login3={user},nonce3={nonce}"
            ),
            client: derive("NDW4 Interactive Client Key"),
            server: derive("NDW4 Interactive Server Key"),
        })
    }

    fn proof(&self, message: &str) -> String {
        let stored = Sha3_512::digest(self.client.as_ref());
        let mut proof = mac(&stored, message).finalize().into_bytes();
        for (byte, key) in proof.iter_mut().zip(self.client.iter()) {
            *byte ^= key;
        }
        B64.encode(proof)
    }

    fn confirm(&self, signature: &str) -> Result<String> {
        let bytes = B64.decode(signature).map_err(|_| "invalid signature")?;
        mac(self.server.as_ref(), &self.message)
            .verify_slice(&bytes)
            .map_err(|_| "wrong server signature")?;
        Ok(self.proof(&format!("{};signature4={signature}", self.message)))
    }
}
