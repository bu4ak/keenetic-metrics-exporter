# Keenetic Metrics Exporter

[English](README.md) · [Grafana](grafana.json) · [MIT](LICENSE)

Отслеживай доступность интернета, скорость, трафик, число устройств, нагрузку и температуру Wi-Fi на роутере Keenetic.

[![Обзор в Grafana со скоростью интернета, устройствами, доступностью, нагрузкой и температурой Wi-Fi](docs/assets/img/grafana.png)](docs/assets/img/grafana.png)

*На скриншоте демоданные. В 10:20 пропал интернет. В 11:10 один из запросов к роутеру завершился ошибкой, но интернет работал.*

## Как это работает

![Grafana запрашивает данные из хранилища. Раз в минуту хранилище обращается к экспортёру. Экспортёр читает шесть разделов RCI.](docs/assets/img/architecture.svg)

На сервере мониторинга запусти отдельный экземпляр экспортёра для каждого роутера.
В этом примере Prometheus или VictoriaMetrics раз в минуту запрашивает `/metrics`.
Экспортёр выполняет шесть параллельных запросов к локальному RCI API роутера.
При обновлении дашборда Grafana читает данные из хранилища.

[Исходник схемы для Excalidraw](docs/assets/img/architecture.excalidraw)

Образ основан на Distroless Static. В контейнере статически собранный бинарник на Rust работает без прав root.
На роутере достаточно KeeneticOS с доступом к RCI. [Клиент keenetic-rci](https://github.com/hexqnt/keenetic-rci) ориентирован на KeeneticOS 5.0+.

## Запуск в Docker

Создай отдельную учётную запись `monitoring`. Включи «Веб-конфигуратор» и «Запретить сохранять настройки системы». Оставь «Командная строка» выключенной.
Укажи адрес своего роутера. Предпочитай HTTPS с доверенным сертификатом. Используй HTTP только в доверенной локальной сети.

Выполни команды под обычным пользователем с доступом к Docker.
Скачай архив своей архитектуры из успешной [сборки ветки master](https://github.com/bu4ak/keenetic-metrics-exporter/actions/workflows/ci.yml?query=branch%3Amaster).
Выполни команду в каталоге с архивом.

```sh
docker load -i "keenetic-metrics-exporter-linux-$(docker version --format '{{.Server.Arch}}').tar.gz"
```

Для сборки из исходников выполни `docker build -t keenetic-metrics-exporter:local .` в каталоге проекта.

Сохрани пароль в отдельном файле. Команды подходят для Bash и Zsh.

```sh
(
  umask 077
  mkdir -p "$HOME/.config/keenetic-metrics-exporter" || exit 1
  printf 'Пароль monitoring → '
  IFS= read -rs password || exit 1
  printf '\n'
  test -n "$password" || exit 1
  file="$HOME/.config/keenetic-metrics-exporter/password"
  touch "$file" && chmod 600 "$file" || exit 1
  printf '%s' "$password" > "$file"
)
```

```sh
docker run -d --name keenetic-metrics-exporter --restart unless-stopped \
  --user "$(id -u):$(id -g)" --read-only --cap-drop=ALL \
  --security-opt=no-new-privileges --log-driver local \
  --mount "type=bind,src=$HOME/.config/keenetic-metrics-exporter/password,dst=/run/secrets/keenetic,readonly" \
  -e KEENETIC_PASSWORD_FILE=/run/secrets/keenetic \
  -e KEENETIC_URL=http://192.168.1.1 \
  -p 127.0.0.1:9709:9709 keenetic-metrics-exporter:local
```

Если прошивка требует [NDW4](https://github.com/Eralde/rci-tools/blob/master/docs/AUTH.ru.md), добавь `-e KEENETIC_AUTH=ndw4` перед именем образа.
Экспортёр проверяет подпись роутера на `/auth`. При ошибке входа он ждёт пять минут. Автоматического перехода на NDW2 нет.

Для собственного центра сертификации замени строку с `KEENETIC_URL` в команде выше этими тремя строками.
Вместо `router.home.arpa` укажи имя из сертификата роутера.

```sh
  --mount "type=bind,src=$HOME/.config/keenetic-metrics-exporter/ca.pem,dst=/run/secrets/ca.crt,readonly" \
  -e SSL_CERT_FILE=/run/secrets/ca.crt \
  -e KEENETIC_URL=https://router.home.arpa \
```

Проверь данные до подключения Prometheus.

```sh
curl -fsS http://127.0.0.1:9709/metrics | awk '/^keenetic_scrape_success/'
```

При полном успехе все шесть строк заканчиваются на `1`. При ошибках проверь `docker logs --tail 30 keenetic-metrics-exporter`.

| Переменная | Назначение |
| --- | --- |
| `KEENETIC_URL` | Обязательный адрес со схемой без пути, параметров и логина |
| `KEENETIC_USER` | Имя пользователя. По умолчанию `monitoring` |
| `KEENETIC_AUTH` | Протокол входа. По умолчанию `ndw2`. Для новых прошивок доступен `ndw4` |
| `KEENETIC_PASSWORD_FILE` | Файл с паролем в одну строку. Экспортёр читает его при запуске |
| `KEENETIC_PASSWORD` | Альтернатива файлу. Задай только один источник пароля |
| `KEENETIC_WAN` | Имя интерфейса провайдера. По умолчанию `ISP`. Для PPPoE проверь имя, например `PPPoE0` |
| `LISTEN_ADDR` | По умолчанию `127.0.0.1:9709` для бинарника и `0.0.0.0:9709` внутри контейнера |

## Prometheus и Grafana

Эндпоинт отдаёт MAC-адреса без авторизации. Ограничь доступ к нему сервером Prometheus.
Экспортёр не публикует IP-адреса клиентов, имена устройств, SSID и серийный номер роутера.

Добавь задание в раздел `scrape_configs` Prometheus на том же сервере.

```yaml
scrape_configs:
  - job_name: keenetic
    scrape_interval: 60s
    scrape_timeout: 10s
    static_configs:
      - targets: ["127.0.0.1:9709"]
```

Если Prometheus работает в Docker, подключи оба контейнера к общей пользовательской сети.
Замени `-p 127.0.0.1:9709:9709` на `--network <имя-сети>`. Укажи цель `keenetic-metrics-exporter:9709`.

Импортируй [grafana.json](grafana.json) и выбери источник Prometheus. Дашборд использует задание `keenetic`.
Укажи в источнике Grafana такой же интервал сбора, как в Prometheus.

- В **Router** выбери роутер. Фильтр **Device** по MAC влияет только на раздел **Devices and traffic**.
- **Availability** отдельно показывает доступность интернета и результат опроса роутера. Серый цвет означает, что достоверных данных нет.
- **Downloaded** и **Uploaded** показывают трафик за последние 24 часа. В первые сутки видны данные с начала сбора.
- **Wi-Fi temperature** показывает температуру самого горячего радиомодуля. Полосы от 70 °C и 80 °C служат ориентирами. Они не отправляют уведомлений.

## Что показывают метрики

| `collector` | Запрос к `/rci/` | Данные |
| --- | --- | --- |
| `system` | `show/system` | Время работы, процессор, память, подкачка и таблица соединений |
| `wan` | `show/interface/stat?name=ISP` | Байты, пакеты, ошибки и отброшенные пакеты в обе стороны |
| `internet` | `show/internet/status` | Оценка доступности интернета, шлюза, DNS и captive portal самим роутером |
| `interfaces` | `show/interface` | Состояние интерфейсов, скорость и дуплекс портов, канал и ширина полосы Wi-Fi, температура |
| `clients` | `show/ip/hotspot` | Активность, регистрация, трафик, время подключения, RSSI, точка доступа, ширина канала и скорость по MAC |
| `version` | `show/version` | Модель и версия прошивки |

- Счётчики клиентов отражают направление со стороны роутера. `receive` означает трафик от устройства, `transmit` — к устройству.
- Клиентские счётчики не гарантируют выделения только интернет-трафика. Для общего трафика провайдера используй WAN.
- Для средней скорости дашборд использует `rate`. Для объёма трафика за сутки он использует `increase`.
- Память соответствует полю `memory` роутера. При его отсутствии экспортёр вычитает свободную память, доступные показатели кеша и буферов.
- Если роутер отключил проверку интернета, экспортёр показывает `keenetic_internet_check_enabled 0` и пропускает результаты проверок.
- Если роутер считает результат недостоверным, панель **Internet** показывает прочерк.
- Состав данных зависит от прошивки. Экспортёр пропускает отсутствующие показатели. Для зарегистрированных отключённых устройств он сохраняет `keenetic_client_active 0`.

### Диагностика

Один опрос запускает шесть параллельных запросов с таймаутом 8 секунд. Экспортёр повторно использует сессию.
Пока опрос идёт, второй запрос к `/metrics` получает HTTP 503. Фонового опроса и кеша нет.

| Условие PromQL | Значение |
| --- | --- |
| `up{job="keenetic"} == 0` | Prometheus не получил метрики экспортёра |
| `keenetic_scrape_success == 0` | Ошибка RCI или неполный ответ раздела. Корректные данные других разделов сохраняются |
| `keenetic_client_records_skipped > 0` | Экспортёр пропустил повреждённые или повторные записи клиентов |
| `keenetic_internet_up == 0` | Роутер сообщает об отсутствии интернета. Проверь также `keenetic_internet_check_reliable` |
| `keenetic_client_registered == 0` | Активное устройство без регистрации |
| `keenetic_interface_full_duplex == 0` | Порт работает в полудуплексе |

## Сборка и публикация

GitHub Actions проверяет форматирование, Clippy, тесты и JSON дашборда.
Для каждого PR и изменения в `master` CI собирает и запускает образы Linux на AMD64 и ARM64.
Для `master` и тегов версий CI хранит архивы образов семь дней.

Тег вида `vX.Y.Z` запускает те же проверки.
После их успеха CI публикует проверенные образы в GHCR под общим тегом `ghcr.io/bu4ak/keenetic-metrics-exporter:X.Y.Z`.

## Разработка

Для локального запуска задай `KEENETIC_URL` и один источник пароля.
Тесты используют локальный имитатор RCI. Сборка проверена на Rust 1.100.

```sh
cargo fmt --all --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --all-targets
cargo run --locked
```
