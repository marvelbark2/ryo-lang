#!/usr/bin/env bash
# OS tuning for high-concurrency HTTP load testing.
# Run on BOTH machines (server and client) once per boot. Needs sudo for sysctl.
# Idempotent and safe to re-run.
set -euo pipefail

echo "[tune] raising file-descriptor limit for this shell"
ulimit -n 1048576 2>/dev/null \
  || echo "  (couldn't raise ulimit -n here; set 'nofile 1048576' in /etc/security/limits.conf and re-login)"

echo "[tune] applying sysctls (sudo)"
# server: deeper accept / SYN queues so bursts of new connections aren't dropped
sudo sysctl -w net.core.somaxconn=65535
sudo sysctl -w net.ipv4.tcp_max_syn_backlog=65535
sudo sysctl -w net.core.netdev_max_backlog=65535
# client: more ephemeral ports + fast reuse so a generator can't exhaust them
sudo sysctl -w net.ipv4.ip_local_port_range="1024 65535"
sudo sysctl -w net.ipv4.tcp_tw_reuse=1
sudo sysctl -w net.ipv4.tcp_fin_timeout=15

echo "[tune] done. (values reset on reboot; persist via /etc/sysctl.d/99-bench.conf if needed)"
