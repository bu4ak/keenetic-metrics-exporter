use std::{
    collections::BTreeMap,
    fmt::{Display, Write},
};

use keenetic_rci::{MacAddress, Uptime};
use serde_json::Value;

// RCI returns numbers both as JSON numbers and decimal strings.
fn number(v: &Value) -> Option<u64> {
    v.as_u64().or_else(|| v.as_str()?.parse().ok())
}

fn decimal(v: &Value) -> Option<f64> {
    v.as_f64()
        .or_else(|| v.as_str()?.parse().ok())
        .filter(|n| n.is_finite())
}

fn link_speed(v: &Value) -> Option<f64> {
    let bytes = decimal(v)? * 1_000_000.0 / 8.0;
    (bytes.is_finite() && bytes >= 0.0).then_some(bytes)
}

fn channel_width(v: &Value) -> Option<u64> {
    number(v)?.checked_mul(1_000_000)
}

fn flag(v: &Value) -> Option<bool> {
    match v.as_str() {
        Some("up" | "yes" | "true") => Some(true),
        Some("down" | "no" | "false") => Some(false),
        _ => v.as_bool(),
    }
}

fn uptime(v: &Value) -> Option<u64> {
    serde_json::from_value::<Uptime>(v.clone())
        .ok()
        .map(|u| u.get().as_secs())
}

fn client_counters(host: &Value) -> [Option<u64>; 2] {
    [number(&host["rxbytes"]), number(&host["txbytes"])]
}

fn has_traffic(host: &Value) -> bool {
    client_counters(host).into_iter().flatten().any(|n| n > 0)
}

fn ratio(used: u64, total: u64) -> Option<f64> {
    (total > 0 && used <= total).then(|| used as f64 / total as f64)
}

fn usage(v: &Value) -> Option<f64> {
    let (used, total) = v.as_str()?.split_whitespace().next()?.split_once('/')?;
    ratio(used.parse().ok()?, total.parse().ok()?)
}

fn client_name(host: &Value) -> Option<String> {
    ["name", "hostname"].into_iter().find_map(|field| {
        let value = host[field].as_str()?.trim();
        if value.parse::<std::net::IpAddr>().is_ok() || value.parse::<MacAddress>().is_ok() {
            return None;
        }
        // DHCP names come from clients. Keep the display label short and single-line.
        let name: String = value
            .chars()
            .filter(|c| c.is_alphanumeric() || " ._+-()'".contains(*c))
            .take(48)
            .collect();
        let name = name.trim();
        (!name.is_empty()).then(|| name.to_owned())
    })
}

fn memory(s: &Value) -> Option<f64> {
    // Keenetic's displayed usage excludes buffers and cache.
    usage(&s["memory"]).or_else(|| {
        let total = number(&s["memtotal"])?;
        let used = total
            .checked_sub(number(&s["memfree"])?)?
            .checked_sub(number(&s["memcache"]).unwrap_or(0))?
            .checked_sub(number(&s["membuffers"]).unwrap_or(0))?;
        ratio(used, total)
    })
}

// Prometheus requires all samples of the same family to be contiguous.
#[derive(Default)]
pub struct Metrics {
    families: BTreeMap<&'static str, String>,
    pub failed: Vec<&'static str>,
    pub client_names: bool,
}

impl Metrics {
    fn add(
        &mut self,
        name: &'static str,
        help: &str,
        labels: &[(&str, &str)],
        value: impl Display,
    ) {
        let out = self.families.entry(name).or_insert_with(|| {
            let kind = if name.ends_with("_total") {
                "counter"
            } else {
                "gauge"
            };
            format!("# HELP keenetic_{name} {help}\n# TYPE keenetic_{name} {kind}\n")
        });
        write!(out, "keenetic_{name}").unwrap();
        if !labels.is_empty() {
            out.push('{');
            for (i, (key, value)) in labels.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                let escaped = value
                    .replace('\\', "\\\\")
                    .replace('\n', "\\n")
                    .replace('"', "\\\"");
                write!(out, "{key}=\"{escaped}\"").unwrap();
            }
            out.push('}');
        }
        writeln!(out, " {value}").unwrap();
    }

    pub fn finish(self) -> String {
        self.families.into_values().collect()
    }

    pub fn collect(
        &mut self,
        name: &'static str,
        data: Option<Value>,
        parse: fn(&mut Self, &Value) -> bool,
    ) {
        let ok = data.is_some_and(|v| {
            let valid = parse(self, &v);
            if !valid {
                eprintln!("{name}: incomplete RCI response");
            }
            valid
        });
        if !ok {
            self.failed.push(name);
        }
        self.add(
            "scrape_success",
            "Whether the RCI collector succeeded.",
            &[("collector", name)],
            u8::from(ok),
        );
    }

    pub fn system(&mut self, s: &Value) -> bool {
        let seconds = uptime(&s["uptime"]);
        let cpu = number(&s["cpuload"]).and_then(|load| ratio(load, 100));
        let ram = memory(s);
        if let Some(n) = seconds {
            self.add("uptime_seconds", "Time since router boot.", &[], n);
        }
        if let Some(n) = cpu {
            self.add("cpu_usage_ratio", "CPU utilization.", &[], n);
        }
        if let Some(n) = ram {
            self.add("memory_usage_ratio", "Fraction of memory in use.", &[], n);
        }
        if let Some(n) = usage(&s["swap"]) {
            self.add("swap_usage_ratio", "Fraction of swap in use.", &[], n);
        }
        if let Some(n) = number(&s["conntotal"]) {
            self.add(
                "connections_capacity",
                "Connection tracking capacity.",
                &[],
                n,
            );
        }
        if let Some(n) = number(&s["connfree"]) {
            self.add(
                "connections_free",
                "Available connection tracking slots.",
                &[],
                n,
            );
        }
        seconds.is_some() && cpu.is_some() && ram.is_some()
    }

    pub fn wan(&mut self, v: &Value) -> bool {
        for (field, name, help) in [
            ("rxbytes", "wan_receive_bytes_total", "Received WAN bytes."),
            (
                "txbytes",
                "wan_transmit_bytes_total",
                "Transmitted WAN bytes.",
            ),
            (
                "rxpackets",
                "wan_receive_packets_total",
                "Received WAN packets.",
            ),
            (
                "txpackets",
                "wan_transmit_packets_total",
                "Transmitted WAN packets.",
            ),
            (
                "rxerrors",
                "wan_receive_errors_total",
                "WAN receive errors.",
            ),
            (
                "txerrors",
                "wan_transmit_errors_total",
                "WAN transmit errors.",
            ),
            (
                "rxdropped",
                "wan_receive_dropped_total",
                "Dropped incoming WAN packets.",
            ),
            (
                "txdropped",
                "wan_transmit_dropped_total",
                "Dropped outgoing WAN packets.",
            ),
        ] {
            if let Some(n) = number(&v[field]) {
                self.add(name, help, &[], n);
            }
        }
        number(&v["rxbytes"]).is_some() && number(&v["txbytes"]).is_some()
    }

    pub fn internet(&mut self, v: &Value) -> bool {
        if let Some(enabled) = flag(&v["enabled"]) {
            self.add(
                "internet_check_enabled",
                "Router internet check enabled.",
                &[],
                u8::from(enabled),
            );
            if !enabled {
                return true;
            }
        }
        for (field, name, help) in [
            (
                "internet",
                "internet_up",
                "Internet access reported by the router.",
            ),
            (
                "reliable",
                "internet_check_reliable",
                "Result considered reliable by the router.",
            ),
            (
                "gateway-accessible",
                "gateway_up",
                "Gateway accessible to the router.",
            ),
            ("dns-accessible", "dns_up", "DNS accessible to the router."),
            (
                "captive-accessible",
                "captive_probe_up",
                "Captive portal probe succeeded.",
            ),
        ] {
            if let Some(ok) = flag(&v[field]) {
                self.add(name, help, &[], u8::from(ok));
            }
        }
        flag(&v["internet"]).is_some()
    }

    pub fn version(&mut self, v: &Value) -> bool {
        let (Some(model), Some(version)) = (v["hw_id"].as_str(), v["title"].as_str()) else {
            return false;
        };
        self.add(
            "router_info",
            "Router model and firmware version.",
            &[("model", model), ("version", version)],
            1,
        );
        true
    }

    pub fn clients(&mut self, v: &Value) -> bool {
        let Some(hosts) = v["host"].as_array() else {
            return false;
        };
        let mut clients = BTreeMap::<_, Vec<_>>::new();
        let mut valid = 0;
        for host in hosts {
            let Some(mac) = host["mac"]
                .as_str()
                .and_then(|s| s.parse::<MacAddress>().ok())
            else {
                continue;
            };
            let active = match host.get("active") {
                None => false,
                Some(value) => {
                    let Some(active) = flag(value) else {
                        continue;
                    };
                    active
                }
            };
            clients.entry(mac).or_default().push((active, host));
            valid += 1;
        }
        let skipped = hosts.len() - clients.len();
        self.add(
            "client_records_skipped",
            "Invalid or duplicate client records.",
            &[],
            skipped,
        );
        if clients.is_empty() && skipped > 0 {
            return false;
        }
        let mut count = 0;
        let mut names = BTreeMap::<String, Vec<String>>::new();
        let mut complete = valid == hosts.len();
        for (mac, records) in clients {
            // After a reconnect RCI can return multiple active IPs for one MAC.
            // Prefer a whole record with traffic over a zeroed duplicate in either order.
            let &(active, host) = records
                .iter()
                .max_by_key(|(active, h)| {
                    (
                        *active,
                        *active && has_traffic(h),
                        if *active {
                            client_counters(h).into_iter().flatten().count()
                        } else {
                            0
                        },
                        flag(&h["registered"]) == Some(true),
                        h["ip"].as_str(),
                    )
                })
                .unwrap();
            let mac = mac.to_string();
            let labels = &[("mac", mac.as_str())];
            if active || flag(&host["registered"]) == Some(true) {
                self.add(
                    "client_active",
                    "Active client or offline registered client.",
                    labels,
                    u8::from(active),
                );
                if self.client_names
                    && let Some(name) = client_name(host)
                {
                    names.entry(name).or_default().push(mac.clone());
                }
            }
            if !active {
                continue;
            }
            count += 1;
            if let Some(registered) = flag(&host["registered"]) {
                self.add(
                    "client_registered",
                    "Active client registered on the router.",
                    labels,
                    u8::from(registered),
                );
            }
            // A partial duplicate can confirm a complete row. Missing fields
            // don't contradict it, but never combine counters from separate rows.
            let counters = client_counters(host);
            let conflict = records.len() > 1
                && records.iter().any(|&(online, other)| {
                    online
                        && has_traffic(other)
                        && client_counters(other)
                            .into_iter()
                            .zip(counters)
                            .any(|(reported, selected)| reported.is_some() && reported != selected)
                });
            complete &= !conflict;
            if let Some(n) = counters[0].filter(|_| !conflict) {
                self.add(
                    "client_receive_bytes_total",
                    "Bytes received by this client (download).",
                    labels,
                    n,
                );
            }
            if let Some(n) = counters[1].filter(|_| !conflict) {
                self.add(
                    "client_transmit_bytes_total",
                    "Bytes sent by this client (upload).",
                    labels,
                    n,
                );
            }
            if let Some(n) = uptime(&host["uptime"]) {
                self.add(
                    "client_uptime_seconds",
                    "Current client connection duration.",
                    labels,
                    n,
                );
            }
            if let Some(n) = decimal(&host["rssi"]).filter(|n| (-127.0..=0.0).contains(n)) {
                self.add(
                    "client_rssi_dbm",
                    "Wi-Fi signal strength at the router.",
                    labels,
                    n,
                );
            }
            if let Some(n) = link_speed(&host["txrate"]).or_else(|| link_speed(&host["speed"])) {
                self.add(
                    "client_link_bytes_per_second",
                    "Wi-Fi transmit rate or Ethernet link speed.",
                    labels,
                    n,
                );
            }
            if let Some(n) = channel_width(&host["ht"]) {
                self.add(
                    "client_channel_width_hertz",
                    "Negotiated Wi-Fi channel width.",
                    labels,
                    n,
                );
            }
            if let Some(ap) = host["ap"].as_str().filter(|s| !s.is_empty()) {
                self.add(
                    "client_wifi_info",
                    "Access point serving the client.",
                    &[("mac", &mac), ("ap", ap)],
                    1,
                );
            }
        }
        // Keep mutable names off counters so a rename never resets traffic history.
        for (name, devices) in names {
            for mac in &devices {
                let display = if devices.len() > 1 {
                    format!("{name} · {}", mac[9..].replace(':', ""))
                } else {
                    name.clone()
                };
                self.add(
                    "client_info",
                    "Display name from the router or DHCP.",
                    &[("mac", mac), ("device", &display)],
                    1,
                );
            }
        }
        self.add("clients", "Active network clients.", &[], count);
        complete
    }

    pub fn interfaces(&mut self, v: &Value) -> bool {
        let Some(interfaces) = v.as_object() else {
            return false;
        };
        let mut links = BTreeMap::new();
        for iface in interfaces.values() {
            if let Some(ports) = iface["port"].as_object() {
                for port in ports.values() {
                    if let Some(id) = port["id"].as_str() {
                        links.insert(id, port);
                    }
                }
            }
        }
        for iface in interfaces.values() {
            if let Some(id) = iface["id"].as_str() {
                links.insert(id, iface);
            }
        }
        let mut found = false;
        for (id, iface) in links {
            let labels = &[("interface", id)];
            if let Some(up) = flag(&iface["link"]) {
                self.add(
                    "interface_link_up",
                    "Interface link state.",
                    labels,
                    u8::from(up),
                );
                found = true;
            }
            if let Some(up) = flag(&iface["connected"]) {
                self.add(
                    "interface_connected",
                    "Interface connected according to the router.",
                    labels,
                    u8::from(up),
                );
            }
            if let Some(n) = link_speed(&iface["speed"]) {
                self.add(
                    "interface_speed_bytes_per_second",
                    "Negotiated interface speed.",
                    labels,
                    n,
                );
            }
            if let Some("full" | "half") = iface["duplex"].as_str() {
                self.add(
                    "interface_full_duplex",
                    "Full-duplex Ethernet link.",
                    labels,
                    u8::from(iface["duplex"] == "full"),
                );
            }
            if let Some(n) = decimal(&iface["temperature"]) {
                self.add(
                    "interface_temperature_celsius",
                    "Interface temperature.",
                    labels,
                    n,
                );
            }
            if !id.starts_with("WifiMaster") && iface["type"] != "WifiMaster" {
                continue;
            }
            if let Some(n) = number(&iface["channel"]) {
                self.add("wifi_channel", "Current Wi-Fi channel number.", labels, n);
            }
            if let Some(n) = channel_width(&iface["bandwidth"]) {
                self.add(
                    "wifi_channel_width_hertz",
                    "Current Wi-Fi channel width.",
                    labels,
                    n,
                );
            }
        }
        found
    }
}
