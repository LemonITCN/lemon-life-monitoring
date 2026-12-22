#!/usr/bin/env bash
# 发布前真装一遍：装服务 → 菜单里开 Web 端 → 登录 → 建监控项 → 查到结果 → 卸载。
# 会往当前机器装系统服务，只在 CI 的一次性机器上跑。用法：scripts/smoke.sh <程序路径>
set -euo pipefail
[ "${CI:-}" = true ] || { echo "只在 CI 上跑" >&2; exit 1; }
BIN="$1"
S=""; [ "${RUNNER_OS:-}" = Windows ] || S="sudo"
URL=http://127.0.0.1:17340
JAR="$(mktemp)"
post() { curl -fsS -b "$JAR" -c "$JAR" -H 'X-Life: 1' -d "$2" "$URL/api/$1"; }

$S "$BIN" install-service
sleep 3
printf '1\n\nsmoke-123\nsmoke-123\n\n0\n' | $S "$BIN"
post login '{"password":"smoke-123"}' | grep '"ok":true'
post call '{"method":"monitor.save","params":{"monitor":{"id":0,"name":"smoke","enabled":true,"interval":5,"timeout":10,"threshold":2,"requests":[{"method":"GET","url":"https://github.com/","expect":"200"}]}}}'
sleep 6
STATE="$(post call '{"method":"state"}')"
echo "$STATE"
grep -q '"status":"up"' <<<"$STATE"
$S "$BIN" install-service   # 覆盖更新
sleep 3
post call '{"method":"state"}' | grep -q smoke
$S "$BIN" uninstall-service
sleep 2
if curl -fsS "$URL/api/session" 2>/dev/null; then echo "卸载后还在运行" >&2; exit 1; fi
echo "实装检查通过"
