# Keenetic Metrics Exporter

Run one exporter per router on a host that can reach the router's local web interface.
Prometheus or VictoriaMetrics scrapes the exporter. Grafana reads stored metrics.
See the [English guide](README.md) or [Russian guide](README.ru.md) for router permissions, configuration and troubleshooting.

## Install

1. Check for an existing deployment first. Follow its deployment configuration for upgrades.
   The [installer](setup.sh) is for a fresh installation with Bash and local Docker. It needs no Rust toolchain.
2. Confirm the local router URL and active WAN interface. Prefer trusted HTTPS. Use HTTP only on a trusted LAN.
   Use the final URL without a path, credentials or redirects. The default WAN interface is `ISP`.
3. Have the owner create a local `monitoring` user. Enable **Web configurator** and **Prohibit saving system settings**.
   Leave SSH, Telnet and other services off. A successful read cannot prove that writes are forbidden.
4. Run as a regular user with Docker access. Set `ROUTER_URL` to the confirmed URL.
   Let the owner type the password directly into the hidden terminal prompt.
   Never request an administrator password or put credentials in chat, commands, logs or Git.

```sh
docker info >/dev/null
bash setup.sh "$ROUTER_URL"
```

For a WAN named `PPPoE0`, prefix the setup command with `KEENETIC_WAN=PPPoE0`.
Device names are optional. Enable `KEENETIC_CLIENT_NAMES=1` only if the owner wants names stored in monitoring data.
Metrics always include client MAC addresses. Keep the endpoint private.

Setup detects NDW4 or NDW2 and checks all six collectors before starting the container.
Expect `6/6 collectors passed`. The password file stays at `~/.config/keenetic-metrics-exporter/password` with mode `0600`.
Setup preserves existing containers and password files. Use the [manual check](README.md#troubleshooting) for an existing installation or a noninteractive shell.
Mount the owner's password file read-only. Never print its contents.

## Connect and verify

- Merge the [scrape job](README.md#3-connect-prometheus-and-grafana) into the existing configuration. Preserve other jobs.
  Use job `keenetic`, interval `60s` and timeout `10s`. A scraper on the host uses `127.0.0.1:9709`.
  A containerized scraper uses `keenetic-metrics-exporter:9709` on a shared user-defined Docker network.
- Import [grafana.json](grafana.json) with a Prometheus data source. Match the scrape interval and select **Router**.
  Confirm `up{job="keenetic"} == 1` and six successful `keenetic_scrape_success` series per instance. Rates need multiple samples.
- For a one-time local check, print only collector results. Each request triggers six router reads. Avoid concurrent scrapes.

```sh
curl -fsS --max-time 10 http://127.0.0.1:9709/metrics |
  awk '/^keenetic_scrape_success\{collector="[a-z]+"\} [01]$/ { print; n++; ok += $2 }
       END { exit (n != 6 || ok != 6) }'
```

If only `wan` fails, check the interface name. For login errors, verify web access and credentials before retrying.
Never downgrade a failed NDW4 login. For manual runs, pass the `KEENETIC_AUTH` value printed by `--check`.

## Develop

- [src/main.rs](src/main.rs) owns configuration, `--check`, the HTTP endpoint and collector scheduling.
  [src/ndw4.rs](src/ndw4.rs) manages shared sessions. [src/metrics.rs](src/metrics.rs) maps router responses to metrics.
- Client `receive` means download. Client `transmit` means upload. Keep counters keyed by MAC across renames.
  Keep optional names in `keenetic_client_info`. Use synthetic devices, responses and screenshots in this public repository.
- Update both guides for configuration changes. Keep site-specific deployment files outside this repository.
  Check [CI](.github/workflows/ci.yml) for dashboard and multi-architecture image tests. Version tags publish images to GHCR.

```sh
cargo fmt --all --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --all-targets
shellcheck setup.sh
```
