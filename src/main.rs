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
    client_names: bool,
    cpu_temp_file: Option<std::path::PathBuf>,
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
                    .map_err(|e| match e {
                        keenetic_rci::Error::Authentication(_) => {
                            "login failed, check the account and web interface access"
                        }
                        keenetic_rci::Error::Transport(_) => {
                            "cannot reach the router, check the URL and HTTPS certificate"
                        }
                        keenetic_rci::Error::Http(ref error)
                            if error.status() == StatusCode::FORBIDDEN =>
                        {
                            "RCI access denied, check web interface permissions"
                        }
                        _ => "invalid or unsuccessful RCI response",
                    })
                }
                Client::Ndw4(session) => session.read(path, query).await,
            }
        };
        match timeout(Duration::from_secs(8), request).await {
            Ok(Ok(reply)) => return Some(reply),
            Ok(Err("login on cooldown")) => {}
            Ok(Err(err)) => eprintln!("{path}: {err}"),
            Err(_) => eprintln!("{path}: timed out"),
        }
        None
    }

    async fn scrape(&self) -> Metrics {
        let (system, wan, clients, internet, interfaces, version) = tokio::join!(
            self.read("show/system"),
            self.read("show/interface/stat"),
            self.read("show/ip/hotspot"),
            self.read("show/internet/status"),
            self.read("show/interface"),
            self.read("show/version"),
        );
        let mut metrics = Metrics::default();
        metrics.client_names = self.client_names;
        metrics.collect("system", system, Metrics::system);
        metrics.collect("wan", wan, Metrics::wan);
        metrics.collect("clients", clients, Metrics::clients);
        metrics.collect("internet", internet, Metrics::internet);
        metrics.collect("interfaces", interfaces, Metrics::interfaces);
        metrics.collect("version", version, Metrics::version);
        if let Some(path) = &self.cpu_temp_file {
            metrics.cpu_temperature(path);
        }
        metrics
    }

    async fn check(&self) -> Result<(), String> {
        let failed = self.scrape().await.failed;
        if failed.is_empty() {
            return Ok(());
        }
        let hint = if failed == ["wan"] {
            "Set KEENETIC_WAN to the active internet interface, for example PPPoE0."
        } else if failed.len() == 6 {
            "Check the local router URL and sign in with the monitoring account in a private browser window."
        } else {
            "Check web interface access and the fields available on this firmware."
        };
        Err(format!("Missing data from {}. {hint}", failed.join(", ")))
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
        exporter.scrape().await.finish(),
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
            let mut value = fs::read_to_string(path).map_err(
                |_| "cannot read KEENETIC_PASSWORD_FILE, check the mount and file permissions",
            )?;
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
    let check = match env::args_os().skip(1).collect::<Vec<_>>().as_slice() {
        [] => false,
        [arg] if arg == "--check" => true,
        _ => return Err("usage: keenetic-metrics-exporter [--check]".into()),
    };
    let url = env::var("KEENETIC_URL").map_err(|_| "KEENETIC_URL is required")?;
    let user = env::var("KEENETIC_USER").unwrap_or_else(|_| "monitoring".into());
    let password = password()?;
    let mode = env::var("KEENETIC_AUTH");
    let mode = match mode.as_deref() {
        Err(env::VarError::NotPresent) if check => ndw4::detect(&url).await?,
        Err(env::VarError::NotPresent) => "ndw2",
        Ok(v) => v,
        _ => return Err("invalid KEENETIC_AUTH".into()),
    };
    let client = match mode {
        "ndw2" => Client::Ndw2(
            KeeneticClient::builder()
                .base_url(url)
                .credentials(user, password)
                .build()?,
        ),
        "ndw4" => Client::Ndw4(ndw4::Session::new(&url, user, password)?),
        _ => return Err("KEENETIC_AUTH must be ndw2 or ndw4".into()),
    };
    let wan = InterfaceId::new(env::var("KEENETIC_WAN").unwrap_or_else(|_| "ISP".into()))?;
    let client_names = match env::var("KEENETIC_CLIENT_NAMES").as_deref() {
        Err(env::VarError::NotPresent) | Ok("0") => false,
        Ok("1") => true,
        _ => return Err("KEENETIC_CLIENT_NAMES must be 0 or 1".into()),
    };
    let exporter = Exporter {
        client,
        wan,
        client_names,
        cpu_temp_file: env::var_os("KEENETIC_CPU_TEMP_FILE").map(Into::into),
    };
    if check {
        exporter.check().await?;
        println!("KEENETIC_AUTH={mode}");
        return Ok(());
    }
    let app = Router::new()
        .route("/metrics", get(metrics))
        .with_state(Arc::new(Mutex::new(exporter)));
    let listener =
        TcpListener::bind(env::var("LISTEN_ADDR").unwrap_or_else(|_| "127.0.0.1:9709".into()))
            .await?;
    eprintln!("Listening on {}", listener.local_addr()?);
    axum::serve(listener, app).await?;
    Ok(())
}
