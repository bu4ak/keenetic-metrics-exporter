# Keenetic Metrics Exporter

[![CI](https://github.com/bu4ak/keenetic-metrics-exporter/actions/workflows/ci.yml/badge.svg)](https://github.com/bu4ak/keenetic-metrics-exporter/actions/workflows/ci.yml)
[Quick start](#quick-start) · [Русская инструкция](README.ru.md) · [Grafana dashboard](grafana.json) · [Agent guide](AGENTS.md) · [MIT](LICENSE)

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
Client counters use the device's perspective. `receive` means download and `transmit` means upload.
They can include LAN traffic. Use the WAN counters for internet usage.

## Quick start

Use a computer on the router's LAN with Bash, Git and local Docker. Nothing runs on the router.

### 1. Create a read-only account

Open the router's local web interface. Under **Management → Users and Access → Local Users and Services**, choose **Create user**.
Use the username `monitoring` and generate a password. The exporter uses a local account, so you can skip API tokens.

| Router permission | Setting |
| --- | --- |
| Web interface (web configurator) | **On** |
| Read-only access to system settings (prohibit saving changes) | **On** |
| Command line (SSH and Telnet), limited administrator, other services | **Off** |

Save the account. Reopen it and check both permissions. Some firmware versions group web users under administrators.
The exporter checks access by reading data. It never tests write access.
If the options differ, check the [Keenetic user guide](https://support.keenetic.com/hopper/kn-3811/en/18476-device-user-management--changing-the-admin-password-.html).
Keep remote management disabled. Never give the exporter your admin password.

### 2. Run the exporter

Use your router's local URL. Prefer trusted HTTPS. Use HTTP only on a trusted LAN.
For PPPoE, prefix the last command with `KEENETIC_WAN=PPPoE0` if that is your active interface.

```sh
git clone --depth 1 https://github.com/bu4ak/keenetic-metrics-exporter.git
cd keenetic-metrics-exporter
bash setup.sh http://192.168.1.1
```

[setup.sh](setup.sh) uses a versioned GHCR image. No Rust build is required.
It prompts for the `monitoring` password without echoing it, detects NDW4 or NDW2 and checks all six collectors.
On success it prints `6/6 collectors passed` and starts a container on `127.0.0.1:9709`.
The password stays in `~/.config/keenetic-metrics-exporter/password` with mode `0600`. The container mounts it read-only.

**Optional device names.** Prefix the setup command with `KEENETIC_CLIENT_NAMES=1` to store router names and DHCP hostnames in metrics.
Grafana prefers the registered name. It falls back to the DHCP hostname, then a short device ID.
Names follow the latest sample in the selected period. Renaming a device keeps its traffic history under the same MAC.
By default the dashboard uses short IDs. Raw metrics always include MAC addresses.
[Preview the device panels with synthetic data](docs/assets/img/devices.png).

### 3. Connect Prometheus and Grafana

Add the following job to Prometheus on the same host.

```yaml
scrape_configs:
  - job_name: keenetic
    scrape_interval: 60s
    scrape_timeout: 10s
    static_configs:
      - targets: ["127.0.0.1:9709"]
```

For Prometheus in Docker, connect the exporter to the same user-defined network with `docker network connect NETWORK keenetic-metrics-exporter`.
Replace `NETWORK` with that network's name and set the target to `keenetic-metrics-exporter:9709`.
Keep the unauthenticated metrics endpoint private.

Reload Prometheus. Import [grafana.json](grafana.json) into Grafana. Select your Prometheus data source and set its scrape interval to `60s`.
Allow a few minutes for the first rates.

- **Router** selects the instance. **Device** filters the traffic and connection panels below the overview.
- **Traffic by device** shows totals for the selected period. Click a heading to sort. Speeds use the last two samples.
- Each speed chart tracks the eight devices with the highest volume in that direction over the selected period.
- Expand **Device connections** for session length, Wi-Fi signal and connection changes. The timeline skips devices whose status stayed the same.
- **Availability** separates internet checks from router polling. Gray means the status is unknown.
- The **Downloaded** and **Uploaded** cards show rolling 24-hour WAN totals. A new installation shows only the traffic recorded so far.
- **Wi-Fi temperature** tracks the hottest radio. The 70 °C and 80 °C bands are visual guides. They trigger no alerts.

**Upgrading from v0.1.0?** Import the updated [dashboard](grafana.json) to correct the reversed client traffic labels.
The counters and their history are unchanged.

### Optional router CPU temperature

Wi-Fi readings belong to the radios. If a separate collector can read a verified CPU sensor **on the router**, have it atomically replace a regular local file every minute with one integer in millidegrees Celsius (e.g. `42500` for 42.5 °C). Set `KEENETIC_CPU_TEMP_FILE` to its path in the exporter process. For Docker, mount the parent directory read-only. Never use the monitoring host's own thermal zone.

With this setting, `keenetic_cpu_temperature_available` is 1 for a valid sample and 0 otherwise. Missing, invalid, future-dated or older-than-180-second files suppress `keenetic_cpu_temperature_celsius`. Freshness uses the file modification time. Only update it on a successful measurement. The six RCI checks are independent of this input. Both CPU temperature metrics are absent by default.

## Troubleshooting

| Symptom | What to check |
| --- | --- |
| Cannot reach `/auth` or a redirect | Use the final local web interface URL, including its scheme and port. Check the HTTPS certificate. |
| Login rejected or access denied | Try signing in as `monitoring` in a private browser window. Check web access and the password. Keep SSH disabled. |
| Only `wan` fails or traffic looks wrong | Check the active WAN interface. For PPPoE, try `KEENETIC_WAN=PPPoE0 bash setup.sh http://192.168.1.1` on a fresh install. |
| Empty graphs | Check the `keenetic` target in Prometheus and run `docker logs --tail 30 keenetic-metrics-exporter`. |
| Container or password file already exists | Setup preserves both. Use the manual check below to diagnose an existing installation. |

<details>
<summary>Manual check, Docker options and local builds</summary>

Mount a file containing a single password line with mode `0600`. Use a regular user with Docker access.
Edit the URL and add `-e KEENETIC_WAN=PPPoE0` if needed.

```sh
docker run --rm --user "$(id -u):$(id -g)" --read-only --cap-drop=ALL \
  --security-opt=no-new-privileges \
  --mount "type=bind,src=$HOME/.config/keenetic-metrics-exporter/password,dst=/run/secrets/keenetic,readonly" \
  -e KEENETIC_PASSWORD_FILE=/run/secrets/keenetic \
  -e KEENETIC_URL=http://192.168.1.1 \
  ghcr.io/bu4ak/keenetic-metrics-exporter:0.1.1 --check
```

`--check` reads all six sections once and exits. On success it prints `KEENETIC_AUTH=ndw4` or `KEENETIC_AUTH=ndw2`.
For a persistent container, remove `--check` and replace `--rm` with `-d --restart unless-stopped --name keenetic-metrics-exporter -p 127.0.0.1:9709:9709`.
Pass the printed setting with `-e` before the image name.

- Manual runs default to `ndw2`. [NDW4](https://github.com/Eralde/rci-tools/blob/master/docs/AUTH.md) verifies the router's signature. A failed NDW4 login pauses logins for five minutes. It never falls back to NDW2.
- Override the default account and interface with `KEENETIC_USER` and `KEENETIC_WAN`. Defaults are `monitoring` and `ISP`.
- For a private CA, mount its PEM file read-only and set `SSL_CERT_FILE` to its container path.
- Each collector reports `keenetic_scrape_success` as 1 or 0. Successful collectors still return data when another fails.
- Requests time out after eight seconds. Overlapping scrapes receive HTTP 503.

To build from source, run these commands from the repository root.

```sh
docker build -t keenetic-metrics-exporter:local .
KEENETIC_IMAGE=keenetic-metrics-exporter:local bash setup.sh http://192.168.1.1
```

</details>

## Builds

CI checks formatting, Clippy, tests and dashboard JSON on pull requests and pushes to `master`.
It builds and starts the Linux image on native AMD64 and ARM64 runners.
Pushes to `master` and version tags retain the image archives for seven days.
After all checks pass, a tag like `vX.Y.Z` publishes the same images as `ghcr.io/bu4ak/keenetic-metrics-exporter:X.Y.Z`.
