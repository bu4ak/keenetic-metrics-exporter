# Keenetic Metrics Exporter

[![CI](https://github.com/bu4ak/keenetic-metrics-exporter/actions/workflows/ci.yml/badge.svg)](https://github.com/bu4ak/keenetic-metrics-exporter/actions/workflows/ci.yml)
[Русская инструкция](README.ru.md) · [Grafana dashboard](grafana.json) · [MIT](LICENSE)

Monitor a Keenetic router with Prometheus and Grafana. Track internet outages, WAN traffic, connected devices, CPU, memory and Wi-Fi temperature.

[![Grafana overview with WAN throughput, connected devices, availability, router load and Wi-Fi temperature](docs/assets/img/grafana.png)](docs/assets/img/grafana.png)

*Synthetic data. At 10:20 the router lost internet access. At 11:10 one collector failed while the internet stayed online.*

## How it works

![Grafana queries storage. Every minute storage scrapes the exporter, which reads six sections of the router's local RCI API.](docs/assets/img/architecture.svg)

Run one exporter per router on your monitoring server.
The Docker image runs a statically linked Rust binary as a non-root user on Distroless Static.
In this example, Prometheus or VictoriaMetrics requests `/metrics` once a minute.
Each request triggers six parallel reads from the router. Refreshing Grafana only queries stored metrics.

[Excalidraw source](docs/assets/img/architecture.excalidraw)

## Metrics

| Collector | Metrics |
| --- | --- |
| `system` | Uptime, CPU, memory, swap and connection tracking capacity |
| `wan` | Bytes, packets, errors and drops in both directions |
| `internet` | Internet, gateway, DNS and captive portal checks |
| `interfaces` | Link status, speed, duplex, temperature, Wi-Fi channel and bandwidth |
| `clients` | Activity, registration, traffic, uptime, signal strength, access point and link speed by MAC |
| `version` | Model and firmware version |

Available fields depend on the firmware. The [RCI client](https://github.com/hexqnt/keenetic-rci) targets KeeneticOS 5.0 and later.
Client counters can include LAN traffic. Use the WAN counters for internet usage.

## Run with Docker

Create a dedicated `monitoring` account with web configurator access and read-only settings. Leave SSH and Telnet disabled for this account.
Build the image from the repository root.

```sh
docker build -t keenetic-metrics-exporter:local .
```

Alternatively, download the AMD64 or ARM64 archive from a successful [master build](https://github.com/bu4ak/keenetic-metrics-exporter/actions/workflows/ci.yml?query=branch%3Amaster).
Run this command in the download directory.

```sh
docker load -i "keenetic-metrics-exporter-linux-$(docker version --format '{{.Server.Arch}}').tar.gz"
```

Save the password as a single line. Run the following commands as a non-root user in Bash or Zsh.

```sh
(
  umask 077
  mkdir -p "$HOME/.config/keenetic-metrics-exporter" || exit 1
  printf 'Password for monitoring → '
  IFS= read -rs password || exit 1
  printf '\n'
  test -n "$password" || exit 1
  file="$HOME/.config/keenetic-metrics-exporter/password"
  touch "$file" && chmod 600 "$file" || exit 1
  printf '%s' "$password" > "$file"
)
```

Set `KEENETIC_URL` to the router's address. Prefer trusted HTTPS. Use HTTP only on a trusted LAN.

```sh
docker run -d --name keenetic-metrics-exporter --restart unless-stopped \
  --user "$(id -u):$(id -g)" --read-only --cap-drop=ALL \
  --security-opt=no-new-privileges --log-driver local \
  --mount "type=bind,src=$HOME/.config/keenetic-metrics-exporter/password,dst=/run/secrets/keenetic,readonly" \
  -e KEENETIC_PASSWORD_FILE=/run/secrets/keenetic \
  -e KEENETIC_URL=http://192.168.1.1 \
  -p 127.0.0.1:9709:9709 keenetic-metrics-exporter:local
```

For routers requiring [NDW4](https://github.com/Eralde/rci-tools/blob/master/docs/AUTH.md), add `-e KEENETIC_AUTH=ndw4` before the image name.
This mode checks the router's signature at `/auth` and never falls back to NDW2.
The default is `ndw2` for compatibility. A failed NDW4 login pauses login attempts for five minutes.

Override `KEENETIC_USER` or `KEENETIC_WAN` if your router uses a different username or WAN interface.
The default WAN is `ISP`. For a private CA, mount its PEM file and set `SSL_CERT_FILE` to its container path.

## Scrape and visualize

```sh
curl -fsS http://127.0.0.1:9709/metrics | awk '/^keenetic_scrape_success/'
```

Each of the six collectors reports `1` on success. A failed collector reports `0` while the others keep returning data.
The exporter runs the six requests concurrently with an eight-second timeout. Overlapping scrapes receive HTTP 503.

Restrict access to Prometheus. The unauthenticated endpoint exposes client MAC addresses.
Add this job to Prometheus on the same host.

```yaml
scrape_configs:
  - job_name: keenetic
    scrape_interval: 60s
    scrape_timeout: 10s
    static_configs:
      - targets: ["127.0.0.1:9709"]
```

For containerized Prometheus, use a shared Docker network and target `keenetic-metrics-exporter:9709`. Omit the port mapping.

Import [grafana.json](grafana.json) into Grafana. Select your Prometheus data source and match its scrape interval to the `keenetic` job.

- **Router** selects the monitored instance. **Device** filters only the **Devices and traffic** section.
- **Availability** separates internet checks from router polling. Gray means the status is unknown.
- **Downloaded** and **Uploaded** show rolling 24-hour totals. A new installation shows only the traffic recorded so far.
- **Wi-Fi temperature** tracks the hottest radio. The 70 °C and 80 °C bands are visual guides. They trigger no alerts.

## Builds

CI checks formatting, Clippy, tests and dashboard JSON on pull requests and pushes to `master`.
It builds and starts the Linux image on native AMD64 and ARM64 runners.
Pushes to `master` and version tags retain the image archives for seven days.
After all checks pass, a tag like `vX.Y.Z` publishes the same images as `ghcr.io/bu4ak/keenetic-metrics-exporter:X.Y.Z`.
