#!/usr/bin/env bash
# On Air server: install or update.  sudo bash install.sh
# Keeps an existing .env (token, settings) and data/ (listener key) on updates.
set -euo pipefail

DIR="$(cd "$(dirname "$0")" && pwd)"
cd "$DIR"
say() { printf '\n== %s\n' "$*"; }

[ "$(id -u)" -eq 0 ] || { echo "Run with sudo: sudo bash install.sh"; exit 1; }
command -v docker >/dev/null || { echo "Docker is not installed."; exit 1; }

say "1/5 Settings (.env)"
if [ -f .env ]; then
  echo "OK: keeping the existing .env"
else
  IP=$(timeout 8 curl -fsS https://api.ipify.org 2>/dev/null || true)
  [ -n "$IP" ] || { echo "Couldn't detect the public IP. Copy .env.example to .env and set PUBLIC_IP."; exit 1; }
  TOKEN=$(openssl rand -hex 24)
  sed -e "s/^ADMIN_TOKEN=.*/ADMIN_TOKEN=$TOKEN/" -e "s/^PUBLIC_IP=.*/PUBLIC_IP=$IP/" .env.example > .env
  chmod 600 .env
  echo "OK: created .env (public IP $IP)"
fi
get() { grep -m1 "^$1=" .env | cut -d= -f2-; }
PORT=$(get PORT); PORT=${PORT:-8880}
ICE_MIN=$(get ICE_PORT_MIN); ICE_MIN=${ICE_MIN:-40000}
ICE_MAX=$(get ICE_PORT_MAX); ICE_MAX=${ICE_MAX:-40100}

say "2/5 Data folder"
mkdir -p data
chown 1000:1000 data   # the container runs as user "node" (uid 1000)
echo "OK"

say "3/5 Firewall (iptables): TCP $PORT, UDP $ICE_MIN-$ICE_MAX"
add_rule() { iptables -C INPUT "$@" -j ACCEPT 2>/dev/null || iptables -I INPUT "$@" -j ACCEPT; }
add_rule -p tcp --dport "$PORT"
add_rule -p udp --dport "$ICE_MIN:$ICE_MAX"
if command -v netfilter-persistent >/dev/null; then netfilter-persistent save >/dev/null 2>&1 && echo "OK: saved"; else echo "OK (netfilter-persistent not found: rules last until reboot)"; fi

say "4/5 Build and start"
timeout -s KILL 600 docker compose up -d --build </dev/null

say "5/5 Check"
ok=""
for _ in $(seq 1 15); do
  if timeout 5 curl -fsS "http://127.0.0.1:$PORT/health" 2>/dev/null | grep -q '"ok":true'; then ok=1; break; fi
  printf '.'; sleep 2
done
echo
if [ -z "$ok" ]; then
  echo "!! the server did not answer. Last log lines:"
  timeout -s KILL 10 docker logs --tail 25 on-air 2>&1 | sed 's/^/   /'
  exit 1
fi
echo "OK: server is up on port $PORT"
echo
echo "Token for the app (Settings -> Server token):"
echo "   $(get ADMIN_TOKEN)"
echo
echo "Also open in Oracle Cloud (VCN -> Security List -> Ingress rules):"
echo "   TCP $PORT and UDP $ICE_MIN-$ICE_MAX from 0.0.0.0/0"
