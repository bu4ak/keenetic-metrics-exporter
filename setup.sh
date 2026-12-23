#!/usr/bin/env bash
set +x
set -euo pipefail
umask 077

fail() { printf '%s\n' "$*" >&2; exit 1; }

[[ $# == 1 && $1 =~ ^https?://[^/@?#[:space:]]+/?$ ]] ||
  fail 'Usage: bash setup.sh http://192.168.1.1  (use your local router URL)'
[[ -t 0 ]] || fail 'Run setup in a terminal to enter the password privately.'
[[ $EUID != 0 ]] || fail 'Run setup as a regular user with Docker access.'
docker info >/dev/null || fail 'Start Docker and check your Docker access.'

name=keenetic-metrics-exporter
image=${KEENETIC_IMAGE:-ghcr.io/bu4ak/keenetic-metrics-exporter:0.1.1}
dir=$HOME/.config/$name
file=$dir/password
if docker container inspect "$name" >/dev/null 2>&1; then
  fail "Container $name already exists. Setup left it unchanged."
fi
[[ ! -e $file && ! -L $file ]] || fail "Password file already exists at $file. Setup left it unchanged."
docker image inspect "$image" >/dev/null 2>&1 || docker pull "$image"

printf '%s\n' 'Use the monitoring account with web interface access and read-only settings.'
# Disable echo before printing the prompt, including on macOS Bash 3.2.
terminal=$(stty -g)
trap 'stty "$terminal"' EXIT
stty -echo
IFS= read -r -p 'Password for monitoring: ' password
stty "$terminal"
trap - EXIT
printf '\n'
[[ -n $password ]] || fail 'The password cannot be empty.'
mkdir -p "$dir"
[[ -O $dir && ! -L $dir ]] || fail "Check the owner of $dir."
(set -C; printf '%s' "$password" > "$file")
unset password
trap 'rm -f -- "$file"' EXIT

options=(--user "$(id -u):$(id -g)" --read-only --cap-drop=ALL --security-opt=no-new-privileges
  --mount "type=bind,src=$file,dst=/run/secrets/keenetic,readonly"
  -e KEENETIC_PASSWORD_FILE=/run/secrets/keenetic -e "KEENETIC_URL=$1"
  -e "KEENETIC_WAN=${KEENETIC_WAN:-ISP}" -e "KEENETIC_CLIENT_NAMES=${KEENETIC_CLIENT_NAMES:-0}")
printf '%s\n' 'Checking router access and all six collectors…'
auth=$(docker run --rm "${options[@]}" "$image" --check)
[[ $auth == KEENETIC_AUTH=ndw[24] ]] || fail 'Unexpected check result. Verify the exporter image version.'

id=$(docker create --name "$name" --restart unless-stopped --log-driver local \
  -p 127.0.0.1:9709:9709 "${options[@]}" -e "$auth" "$image")
if ! docker start "$id" >/dev/null; then
  docker rm "$id" >/dev/null
  fail 'Could not start the exporter. Check whether port 9709 is available.'
fi
trap - EXIT
printf '6/6 collectors passed (%s). Metrics: http://127.0.0.1:9709/metrics\n' "${auth#*=}"
