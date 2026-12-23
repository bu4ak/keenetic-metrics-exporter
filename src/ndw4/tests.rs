use super::*;
use axum::{Router, body::Bytes, http::HeaderMap, response::IntoResponse, routing::get};
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::net::TcpListener;

const USER: &str = "monitoring";
const PASSWORD: &str = "synthetic-example";

fn challenge(first: &str) -> Value {
    json!({"nonce":format!("{first}ZW5k"),"salt":"q6urq6urq6urq6urq6urqw==","iter":"02","memcost":32})
}

#[test]
fn matches_independent_ndw4_vector_and_checks_server() {
    // Synthetic vector generated with node:crypto. The raw "02" is part of the transcript.
    let first = "MDEyMzQ1Njc4OWFiY2RlZg==";
    let keys = Keys::derive(USER, PASSWORD, first, &challenge(first)).unwrap();
    assert_eq!(
        keys.proof(&keys.message),
        "ffM83b6CdGWuYgrkE8mOFxf6/D5dftJNaLLhGwDFphu806aGp/548rF00flgzATKfPhIDFjYgFH2PnUWZMunsA=="
    );
    let sig =
        "Pct3qiB8hYdXge4EdoSbgVsb9k4v8HoWqYd6QUkV2rwXXZQEq2LnC1lcBrUZhsh/S6WImzfN207x78wLcAamKA==";
    assert_eq!(
        keys.confirm(sig).unwrap(),
        "fQZGvktAPueiIW/OavGzvjUvjH/QVeAE4UzHUtCi75YHrPIqHix9d9NIcYpGyRI8pQA4fwbK8FRGdQb1JKIc3Q=="
    );
    assert!(keys.confirm(&B64.encode([0; 64])).is_err());
}

#[test]
fn rejects_bad_challenge_before_deriving_keys() {
    for (field, invalid) in [
        ("nonce", json!("different")),
        ("nonce", json!("same")),
        ("salt", json!("AA==")),
        ("iter", json!(0)),
        ("iter", json!("65")),
        ("memcost", json!(262145)),
    ] {
        let mut data = challenge("same");
        data[field] = invalid;
        assert!(Keys::derive(USER, PASSWORD, "same", &data).is_err());
    }
}

async fn mock(login_count: Arc<AtomicUsize>, bad_signature: bool) -> Session {
    let app = Router::new()
        .route(
            "/auth",
            get(move || async move {
                login_count.fetch_add(1, Ordering::SeqCst);
                (
                    StatusCode::UNAUTHORIZED,
                    [
                        ("www-authenticate", r#"x-ndw2-interactive realm="mock""#),
                        ("x-ndm-realm", "mock"),
                        ("x-ndm-challenge", "legacy"),
                        (
                            "www-authenticate",
                            r#"x-ndw4-interactive realm="mock" endpoint="/auth""#,
                        ),
                        ("set-cookie", "session=mock; Path=/"),
                    ],
                )
            })
            .post(move |headers: HeaderMap, body: Bytes| async move {
                assert_eq!(headers["cookie"], "session=mock");
                let data: Value = serde_json::from_slice(&body).unwrap();
                assert_eq!(data["login"], USER);
                let nonce = data["nonce"].as_str().unwrap();
                let reply = |v: Value| {
                    (
                        StatusCode::UNAUTHORIZED,
                        [("x-ndm-data", B64.encode(v.to_string()))],
                    )
                        .into_response()
                };
                let Some(first) = nonce.strip_suffix("ZW5k") else {
                    assert_eq!(B64.decode(nonce).unwrap().len(), 16);
                    return reply(challenge(nonce));
                };
                let keys = Keys::derive(USER, PASSWORD, first, &challenge(first)).unwrap();
                let sig = B64.encode(
                    mac(keys.server.as_ref(), &keys.message)
                        .finalize()
                        .into_bytes(),
                );
                if let Some(proof) = data.get("proof") {
                    assert_eq!(proof, &keys.proof(&keys.message));
                    return reply(
                        json!({"signature": if bad_signature {B64.encode([0;64])} else {sig}}),
                    );
                }
                assert!(!bad_signature);
                assert_eq!(data["signature-proof"], keys.confirm(&sig).unwrap());
                (StatusCode::OK, [("set-cookie", "session=ready; Path=/")]).into_response()
            }),
        )
        .route(
            "/rci/show/system",
            get(|headers: HeaderMap| async move {
                if headers.get("cookie").is_some_and(|s| s == "session=ready") {
                    (StatusCode::OK, r#"{"uptime":10}"#)
                } else {
                    (StatusCode::UNAUTHORIZED, "")
                }
            }),
        );
    let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", socket.local_addr().unwrap());
    tokio::spawn(axum::serve(socket, app).into_future());
    Session::new(&url, USER.into(), PASSWORD.into()).unwrap()
}

#[tokio::test]
async fn collectors_share_login_and_renew_an_expired_session_once() {
    let count = Arc::new(AtomicUsize::new(0));
    let session = mock(count.clone(), false).await;
    for expected in [1, 1, 2] {
        if expected == 2 {
            let mut state = session.state.lock().await;
            state.client = Some(Arc::new(Client::builder().no_proxy().build().unwrap()));
            state.retry_at = Instant::now();
        }
        let read = || session.read("show/system", &[]);
        let (a, b) = tokio::join!(read(), read());
        assert_eq!(a.unwrap()["uptime"], 10);
        assert_eq!(b.unwrap()["uptime"], 10);
        assert_eq!(count.load(Ordering::SeqCst), expected);
    }
}

#[tokio::test]
async fn setup_detects_ndw4_before_logging_in() {
    let count = Arc::new(AtomicUsize::new(0));
    let session = mock(count.clone(), false).await;
    assert_eq!(detect(session.origin.as_str()).await.unwrap(), "ndw4");
    assert_eq!(count.load(Ordering::SeqCst), 1);
    assert!(session.state.lock().await.client.is_none());
}

#[test]
fn malformed_ndw4_offer_cannot_select_legacy_auth() {
    let response: Response = axum::http::Response::builder()
        .status(401)
        .header("x-ndm-realm", "mock")
        .header("x-ndm-challenge", "legacy")
        .header(
            "www-authenticate",
            r#"x-ndw4-interactive endpoint="/elsewhere""#,
        )
        .body("")
        .unwrap()
        .into();
    assert!(protocol(&response).is_err());
}

#[tokio::test]
async fn invalid_signature_aborts_login_and_suppresses_retries() {
    let count = Arc::new(AtomicUsize::new(0));
    let session = mock(count.clone(), true).await;
    assert_eq!(
        session.read("show/system", &[]).await.unwrap_err(),
        "wrong server signature"
    );
    assert_eq!(
        session.read("show/system", &[]).await.unwrap_err(),
        "login on cooldown"
    );
    assert_eq!(count.load(Ordering::SeqCst), 1);
}
