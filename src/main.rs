mod metrics;
mod ndw4;
#[cfg(test)]
mod tests;

use std::{env, error::Error, fs, sync::Arc, time::Duration};

use axum::{
    Router,
    extract::State,
    http::{StatusCode, header},
    response::IntoResponse,
    routing::get,
};
use keenetic_rci::{InterfaceId, KeeneticClient};
use serde_json::Value;
use tokio::{net::TcpListener, sync::Mutex, time::timeout};

use metrics::Metrics;

enum Client {
    Ndw2(KeeneticClient),
    Ndw4(ndw4::Session),
}

struct Exporter {
    client: Client,
    wan: InterfaceId,
}

impl Exporter {
    async fn read(&self, path: &str) -> Option<Value> {
        let request = async {
            let query = [("name", self.wan.as_str())];
            let query = if path == "show/interface/stat" {
                &query[..]
            } else {
                &[]
            };
            match &self.client {
                Client::Ndw2(client) => {
                    let endpoint = path.parse().expect("static RCI path");
                    if query.is_empty() {
                        client.get_raw(&endpoint).await
                    } else {
                        client.get_with_query(&endpoint, query).await
                    }
                    .map_err(|e| e.to_string())
                }
                Client::Ndw4(session) => session.read(path, query).await.map_err(String::from),
            }
        };
        match timeout(Duration::from_secs(8), request).await {
            Ok(Ok(reply)) => return Some(reply),
            Ok(Err(err)) => eprintln!("{path}: {err}"),
            Err(_) => eprintln!("{path}: timed out"),
        }
        None
    }

    async fn scrape(&self) -> String {
        let (system, wan, clients, internet, interfaces, version) = tokio::join!(
            self.read("show/system"),
            self.read("show/interface/stat"),
            self.read("show/ip/hotspot"),
            self.read("show/internet/status"),
            self.read("show/interface"),
            self.read("show/version"),
        );
        let mut metrics = Metrics::default();
        metrics.collect("system", system, Metrics::system);
        metrics.collect("wan", wan, Metrics::wan);
        metrics.collect("clients", clients, Metrics::clients);
        metrics.collect("internet", internet, Metrics::internet);
        metrics.collect("interfaces", interfaces, Metrics::interfaces);
        metrics.collect("version", version, Metrics::version);
        metrics.finish()
    }
}

async fn metrics(State(state): State<Arc<Mutex<Exporter>>>) -> impl IntoResponse {
    let Ok(exporter) = state.try_lock() else {
        return Err((
            StatusCode::SERVICE_UNAVAILABLE,
            "Scrape already in progress\n",
        ));
    };
    Ok((
        [
            (
                header::CONTENT_TYPE,
                "text/plain; version=0.0.4; charset=utf-8",
            ),
            (header::CACHE_CONTROL, "no-store"),
        ],
        exporter.scrape().await,
    ))
}

fn password() -> Result<String, Box<dyn Error>> {
    let password = match (
        env::var_os("KEENETIC_PASSWORD"),
        env::var_os("KEENETIC_PASSWORD_FILE"),
    ) {
        (Some(value), None) => value
            .into_string()
            .map_err(|_| "KEENETIC_PASSWORD must be UTF-8")?,
        (None, Some(path)) => {
            let mut value = fs::read_to_string(path)?;
            if value.ends_with('\n') {
                value.pop();
                if value.ends_with('\r') {
                    value.pop();
                }
            }
            value
        }
        _ => return Err("Set exactly one of KEENETIC_PASSWORD or KEENETIC_PASSWORD_FILE".into()),
    };
    if password.is_empty() || password.contains(['\n', '\r']) {
        return Err("Expected one non-empty password line".into());
    }
    Ok(password)
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn Error>> {
    let url = env::var("KEENETIC_URL").map_err(|_| "KEENETIC_URL is required")?;
    let user = env::var("KEENETIC_USER").unwrap_or_else(|_| "monitoring".into());
    let password = password()?;
    let client = match env::var("KEENETIC_AUTH").as_deref() {
        Err(env::VarError::NotPresent) | Ok("ndw2") => Client::Ndw2(
            KeeneticClient::builder()
                .base_url(url)
                .credentials(user, password)
                .build()?,
        ),
        Ok("ndw4") => Client::Ndw4(ndw4::Session::new(&url, user, password)?),
        _ => return Err("KEENETIC_AUTH must be ndw2 or ndw4".into()),
    };
    let wan = InterfaceId::new(env::var("KEENETIC_WAN").unwrap_or_else(|_| "ISP".into()))?;
    let app = Router::new()
        .route("/metrics", get(metrics))
        .with_state(Arc::new(Mutex::new(Exporter { client, wan })));
    let listener =
        TcpListener::bind(env::var("LISTEN_ADDR").unwrap_or_else(|_| "127.0.0.1:9709".into()))
            .await?;
    eprintln!("Listening on {}", listener.local_addr()?);
    axum::serve(listener, app).await?;
    Ok(())
}
