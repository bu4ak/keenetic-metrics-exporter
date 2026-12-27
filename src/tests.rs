use super::*;
use axum::{body::to_bytes, http::Uri};
use serde_json::json;

fn contains(text: &str, samples: &[&str]) {
    for sample in samples {
        assert!(
            text.lines().any(|line| line == *sample),
            "missing {sample} in {text}"
        );
    }
}

#[test]
fn names_are_optional_and_do_not_change_counter_labels() {
    let mut hosts = json!({"host":[
        {"mac":"02:00:00:00:00:01","active":true,"name":" Kitchen TV ","hostname":"dhcp","txbytes":100},
        {"mac":"02:00:00:00:00:02","registered":true,"name":"  ","hostname":"Лампа"},
        {"mac":"02:00:00:00:00:03","active":true,"name":"Tablet"},
        {"mac":"02:00:00:00:00:04","active":true,"hostname":"Tablet"},
        {"mac":"02:00:00:00:00:05","active":true,"name":"192.0.2.1","hostname":"02:00:00:00:00:05"},
        {"mac":"02:00:00:00:00:06","active":false,"name":"Forgotten"},
    ]});
    let scrape = |data: &Value, enabled| {
        let mut m = Metrics::default();
        m.client_names = enabled;
        assert!(m.clients(data));
        m.finish()
    };
    let ordinary = scrape(&hosts, false);
    assert!(!ordinary.contains("client_info") && !ordinary.contains("Kitchen"));
    let named = scrape(&hosts, true);
    contains(
        &named,
        &[
            r#"keenetic_client_info{mac="02:00:00:00:00:01",device="Kitchen TV"} 1"#,
            r#"keenetic_client_info{mac="02:00:00:00:00:02",device="Лампа"} 1"#,
            r#"keenetic_client_info{mac="02:00:00:00:00:03",device="Tablet · 000003"} 1"#,
            r#"keenetic_client_info{mac="02:00:00:00:00:04",device="Tablet · 000004"} 1"#,
        ],
    );
    assert_eq!(named.matches("keenetic_client_info{").count(), 4);
    hosts["host"][0]["name"] = json!("Office TV");
    let renamed = scrape(&hosts, true);
    assert!(renamed.contains("Office TV") && !renamed.contains("Kitchen TV"));
    for text in [named, renamed] {
        assert_eq!(
            text.lines()
                .filter(|l| !l.contains("keenetic_client_info"))
                .collect::<Vec<_>>(),
            ordinary.lines().collect::<Vec<_>>()
        );
    }
}

#[tokio::test]
async fn setup_detects_advertised_auth_without_trying_a_password() {
    let router = Router::new().route(
        "/auth",
        get(|| async {
            (
                StatusCode::UNAUTHORIZED,
                [("x-ndm-realm", "demo"), ("x-ndm-challenge", "test")],
            )
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(axum::serve(listener, router).into_future());
    assert_eq!(ndw4::detect(&url).await.unwrap(), "ndw2");
    assert!(ndw4::detect(&format!("{url}/wrong-path")).await.is_err());
}

#[test]
fn one_bad_field_does_not_hide_other_clients_or_counters() {
    let mut m = Metrics::default();
    let data = json!({"host":[
        {"mac":"02:00:00:00:00:01","active":true,"rxbytes":5000000000_u64,"txbytes":13,"rssi":"-54","txrate":150},
        {"mac":"02:00:00:00:00:02","active":true,"speed":"1000","uptime":20,"rssi":""},
        {"mac":"02:00:00:00:00:03","active":true,"registered":false,"rssi":-53.5,
            "ap":"WifiMaster1/AccessPoint0","txrate":86.5,"ht":80},
        {"mac":"02:00:00:00:00:04","active":true,"rssi":"NaN","rxbytes":"11","name":"private"},
        {"mac":"02:00:00:00:00:05","registered":true,"rssi":"unknown","txbytes":42},
        {"mac":"02:00:00:00:00:06","active":false,"rssi":"bad"},
    ]});
    assert!(m.clients(&data));
    let out = m.finish();
    contains(
        &out,
        &[
            "keenetic_clients 4",
            "keenetic_client_receive_bytes_total{mac=\"02:00:00:00:00:01\"} 5000000000",
            "keenetic_client_transmit_bytes_total{mac=\"02:00:00:00:00:01\"} 13",
            "keenetic_client_rssi_dbm{mac=\"02:00:00:00:00:01\"} -54",
            "keenetic_client_link_bytes_per_second{mac=\"02:00:00:00:00:02\"} 125000000",
            "keenetic_client_rssi_dbm{mac=\"02:00:00:00:00:03\"} -53.5",
            "keenetic_client_registered{mac=\"02:00:00:00:00:03\"} 0",
            "keenetic_client_channel_width_hertz{mac=\"02:00:00:00:00:03\"} 80000000",
            "keenetic_client_link_bytes_per_second{mac=\"02:00:00:00:00:03\"} 10812500",
            "keenetic_client_receive_bytes_total{mac=\"02:00:00:00:00:04\"} 11",
            "keenetic_client_active{mac=\"02:00:00:00:00:05\"} 0",
        ],
    );
    assert_eq!(out.matches("keenetic_client_rssi_dbm{").count(), 2);
    assert!(!out.contains("02:00:00:00:00:06") && !out.contains("private"));
}

#[test]
fn keep_valid_clients_once_and_report_a_partial_scrape() {
    let mut m = Metrics::default();
    let data = json!({"host":[
        {"mac":"bad","active":true},
        {"mac":"02:00:00:00:00:bb","active":"invalid"},
        {"mac":"02:00:00:00:00:AA","active":true,"txbytes":5},
        {"mac":"02:00:00:00:00:aa","registered":true},
    ]});
    m.collect("clients", Some(data), Metrics::clients);
    let out = m.finish();
    contains(
        &out,
        &[
            "keenetic_scrape_success{collector=\"clients\"} 0",
            "keenetic_client_records_skipped 3",
            "keenetic_clients 1",
            "keenetic_client_transmit_bytes_total{mac=\"02:00:00:00:00:aa\"} 5",
        ],
    );
    assert_eq!(out.matches("keenetic_client_active{").count(), 1);
    let mut empty = Metrics::default();
    assert!(empty.clients(&json!({"host":[]})));
    contains(&empty.finish(), &["keenetic_clients 0"]);
}

#[test]
fn zero_duplicate_does_not_reset_client_counters() {
    let live = json!({
        "mac":"02:00:00:00:00:AA","ip":"192.0.2.1","active":true,
        "rxbytes":"5000000000","txbytes":2300,"uptime":700
    });
    let empty = json!({
        "mac":"02:00:00:00:00:aa","ip":"192.0.2.2","active":true,
        "rxbytes":0,"txbytes":"0","uptime":12
    });
    for pair in [[&live, &empty], [&empty, &live]] {
        let mut m = Metrics::default();
        m.collect("clients", Some(json!({"host":pair})), Metrics::clients);
        let out = m.finish();
        contains(
            &out,
            &[
                "keenetic_clients 1",
                "keenetic_client_records_skipped 1",
                r#"keenetic_scrape_success{collector="clients"} 1"#,
                r#"keenetic_client_receive_bytes_total{mac="02:00:00:00:00:aa"} 5000000000"#,
                r#"keenetic_client_transmit_bytes_total{mac="02:00:00:00:00:aa"} 2300"#,
                r#"keenetic_client_uptime_seconds{mac="02:00:00:00:00:aa"} 700"#,
            ],
        );
        assert_eq!(
            out.matches("keenetic_client_receive_bytes_total{").count(),
            1
        );
        assert_eq!(
            out.matches("keenetic_client_transmit_bytes_total{").count(),
            1
        );
    }
}

#[test]
fn genuine_zero_and_one_way_traffic_survive_duplicate_records() {
    let active = json!({"mac":"02:00:00:00:00:01","active":true,"rxbytes":0,"txbytes":0});
    let offline = json!({"mac":"02:00:00:00:00:01","active":false,"rxbytes":5,"txbytes":7});
    let mut sender = active.clone();
    sender["txbytes"] = json!("11");
    for (records, sent) in [
        (vec![&active], 0),
        (vec![&active, &offline], 0),
        (vec![&sender, &active, &offline], 11),
        (vec![&active, &sender, &sender], 11),
    ] {
        let mut m = Metrics::default();
        assert!(m.clients(&json!({"host":records})));
        contains(
            &m.finish(),
            &[
                r#"keenetic_client_receive_bytes_total{mac="02:00:00:00:00:01"} 0"#,
                &format!(
                    r#"keenetic_client_transmit_bytes_total{{mac="02:00:00:00:00:01"}} {sent}"#
                ),
            ],
        );
    }
}

#[test]
fn a_single_zero_counter_beats_an_empty_duplicate_in_either_order() {
    let empty = json!({"mac":"02:00:00:00:00:01","active":true,"ip":"192.0.2.1","registered":true});
    for (field, direction) in [("rxbytes", "receive"), ("txbytes", "transmit")] {
        let mut partial = empty.clone();
        partial[field] = json!(0);
        for rows in [[&partial, &empty], [&empty, &partial]] {
            let mut m = Metrics::default();
            assert!(m.clients(&json!({"host":rows})));
            let out = m.finish();
            contains(
                &out,
                &[
                    "keenetic_clients 1",
                    "keenetic_client_records_skipped 1",
                    &format!(
                        r#"keenetic_client_{direction}_bytes_total{{mac="02:00:00:00:00:01"}} 0"#
                    ),
                ],
            );
            assert_eq!(out.matches("_bytes_total{").count(), 1);
        }
    }
}

#[test]
fn partial_duplicates_only_conflict_on_reported_counters() {
    let full = json!({"mac":"02:00:00:00:00:01","active":true,"rxbytes":123,"txbytes":8});
    for (field, value, conflict) in [
        ("rxbytes", 123, false),
        ("rxbytes", 124, true),
        ("txbytes", 8, false),
        ("txbytes", 9, true),
    ] {
        let mut partial = json!({"mac":"02:00:00:00:00:01","active":true});
        partial[field] = json!(value);
        for rows in [[&partial, &full], [&full, &partial]] {
            let mut m = Metrics::default();
            m.collect("clients", Some(json!({"host":rows})), Metrics::clients);
            let out = m.finish();
            if conflict {
                contains(&out, &[r#"keenetic_scrape_success{collector="clients"} 0"#]);
                assert!(!out.contains("_bytes_total{"));
            } else {
                contains(
                    &out,
                    &[
                        r#"keenetic_scrape_success{collector="clients"} 1"#,
                        r#"keenetic_client_receive_bytes_total{mac="02:00:00:00:00:01"} 123"#,
                        r#"keenetic_client_transmit_bytes_total{mac="02:00:00:00:00:01"} 8"#,
                    ],
                );
            }
        }
    }
}

#[test]
fn conflicting_active_counters_only_affect_their_own_mac() {
    let mut m = Metrics::default();
    let data = json!({"host":[
        {"mac":"02:00:00:00:00:01","active":true,"rxbytes":123,"txbytes":8},
        {"mac":"02:00:00:00:00:01","active":true,"rxbytes":5,"txbytes":90},
        {"mac":"02:00:00:00:00:01","active":true,"rxbytes":0,"txbytes":0},
        {"mac":"02:00:00:00:00:02","active":true,"rxbytes":234,"txbytes":20},
    ]});
    m.collect("clients", Some(data), Metrics::clients);
    let out = m.finish();
    contains(
        &out,
        &[
            "keenetic_clients 2",
            "keenetic_client_records_skipped 2",
            r#"keenetic_scrape_success{collector="clients"} 0"#,
            r#"keenetic_client_active{mac="02:00:00:00:00:01"} 1"#,
            r#"keenetic_client_receive_bytes_total{mac="02:00:00:00:00:02"} 234"#,
            r#"keenetic_client_transmit_bytes_total{mac="02:00:00:00:00:02"} 20"#,
        ],
    );
    assert_eq!(out.matches("_bytes_total{").count(), 2);
}

#[test]
fn memory_excludes_cache_and_never_wraps() {
    let mut m = Metrics::default();
    assert!(m.system(&json!({"cpuload":"7","uptime":"1 day, 00:01:00",
        "memtotal":512,"memfree":128,"memcache":100,"membuffers":28,"swap":"0/0"})));
    let out = m.finish();
    contains(
        &out,
        &[
            "keenetic_uptime_seconds 86460",
            "keenetic_cpu_usage_ratio 0.07",
            "keenetic_memory_usage_ratio 0.5",
        ],
    );
    assert!(!out.contains("swap_usage"));
    let mut invalid = Metrics::default();
    assert!(!invalid.system(&json!({"cpuload":101,"uptime":"1","memtotal":1,"memfree":2})));
    let out = invalid.finish();
    assert!(!out.contains("usage_ratio"));
    contains(&out, &["keenetic_uptime_seconds 1"]);
}

#[test]
fn router_counters_and_disabled_internet_check() {
    let mut m = Metrics::default();
    assert!(m.wan(&json!({"rxbytes":"123","txbytes":456,"rxerrors":2,"txdropped":7})));
    assert!(m.internet(&json!({"enabled":false,"internet":true,"dns-accessible":false})));
    let out = m.finish();
    contains(
        &out,
        &[
            "keenetic_wan_receive_bytes_total 123",
            "keenetic_wan_transmit_bytes_total 456",
            "keenetic_wan_receive_errors_total 2",
            "keenetic_wan_transmit_dropped_total 7",
            "keenetic_internet_check_enabled 0",
        ],
    );
    assert!(!out.contains("keenetic_internet_up") && !out.contains("keenetic_dns_up"));
}

#[test]
fn interfaces_deduplicate_switch_ports_and_escape_labels() {
    let mut m = Metrics::default();
    let port = json!({"id":"GigabitEthernet0/1","link":"up","speed":"1000","duplex":"full"});
    assert!(m.interfaces(&json!({
        "switch":{"id":"GigabitEthernet0","port":{"1":port}},
        "1":port,
        "radio":{"id":"WifiMaster0","link":"up","temperature":58,"bandwidth":"20","channel":2}
    })));
    assert!(m.version(&json!({"hw_id":"KN-3811","title":"5\"\\\nnext","serial":"hidden"})));
    let out = m.finish();
    contains(
        &out,
        &[
            "keenetic_interface_speed_bytes_per_second{interface=\"GigabitEthernet0/1\"} 125000000",
            "keenetic_interface_full_duplex{interface=\"GigabitEthernet0/1\"} 1",
            "keenetic_interface_temperature_celsius{interface=\"WifiMaster0\"} 58",
            "keenetic_wifi_channel_width_hertz{interface=\"WifiMaster0\"} 20000000",
            "keenetic_router_info{model=\"KN-3811\",version=\"5\\\"\\\\\\nnext\"} 1",
        ],
    );
    assert_eq!(
        out.matches("keenetic_interface_link_up{interface=\"GigabitEthernet0/1\"}")
            .count(),
        1
    );
    assert!(!out.contains("hidden"));
}

#[tokio::test]
async fn independent_rci_requests_and_backpressure() {
    let router = Router::new()
        .route(
            "/rci/show/system",
            get(|| async {
                r#"{"uptime":10,"cpuload":0,"memory":"1/4","memfree":0,"memtotal":4}"#
            }),
        )
        .route(
            "/rci/show/interface/stat",
            get(|uri: Uri| async move {
                if uri.query() == Some("name=GigabitEthernet0%2FVlan2") {
                    r#"{"rxbytes":11,"txbytes":21}"#
                } else {
                    "{}"
                }
            }),
        )
        .route("/rci/show/ip/hotspot", get(|| async { r#"{"host":[]}"# }))
        .route(
            "/rci/show/internet/status",
            get(|| async { r#"{"internet":false,"dns-accessible":true}"# }),
        )
        .route(
            "/rci/show/interface",
            get(|| async { r#"{"eth":{"id":"eth","link":"down"}}"# }),
        )
        .route("/rci/show/version", get(|| async { StatusCode::NOT_FOUND }));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let client = KeeneticClient::builder()
        .base_url(format!("http://{}", listener.local_addr().unwrap()))
        .build()
        .unwrap();
    tokio::spawn(axum::serve(listener, router).into_future());
    let state = Arc::new(Mutex::new(Exporter {
        client: Client::Ndw2(client),
        wan: "GigabitEthernet0/Vlan2".parse().unwrap(),
        client_names: false,
    }));
    let busy = state.lock().await;
    assert_eq!(
        metrics(State(state.clone())).await.into_response().status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    drop(busy);
    let response = metrics(State(state.clone())).await.into_response();
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), 16384).await.unwrap();
    let text = std::str::from_utf8(&body).unwrap();
    contains(
        text,
        &[
            "keenetic_scrape_success{collector=\"version\"} 0",
            "keenetic_scrape_success{collector=\"clients\"} 1",
            "keenetic_memory_usage_ratio 0.25",
            "keenetic_wan_receive_bytes_total 11",
            "keenetic_internet_up 0",
            "keenetic_dns_up 1",
            "keenetic_interface_link_up{interface=\"eth\"} 0",
        ],
    );
    assert_eq!(text.matches("keenetic_scrape_success{").count(), 6);
    assert!(!text.contains("keenetic_router_info"));
    let err = state.lock().await.check().await.unwrap_err();
    assert!(err.contains("version") && !err.contains("keenetic_clients"));
}
