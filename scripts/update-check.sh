#!/usr/bin/env bash
# 自动更新真跑一遍：假官网 → 装上新版本并自己重启 → 签名不对的拒收 → 起不来的版本自动换回。
# 用测试密钥另编几份程序，和发布的程序无关。接在 smoke.sh 后面跑（沿用它设的 Web 端密码），只在 CI 的一次性机器上跑。
set -euo pipefail
[ "${CI:-}" = true ] || { echo "只在 CI 上跑" >&2; exit 1; }
S="sudo"; X=""; PY=python3; SSL=openssl
case "${RUNNER_OS:-}" in
  Windows) S=""; X=.exe; PY=python; PLAT=windows-x86_64 ;;
  macOS) SSL="$(brew --prefix openssl@3)/bin/openssl"; PLAT=macos-x86_64 ;;
  *) PLAT=linux-x86_64 ;;
esac
W="$RUNNER_TEMP/upd"; SITE="$W/site"; mkdir -p "$SITE"
URL=http://127.0.0.1:17340; JAR="$W/jar"
post() { curl -fsS -m 20 -b "$JAR" -c "$JAR" -H 'X-Life: 1' -d "$2" "$URL/api/$1"; }
state() { post call '{"method":"state"}' 2>/dev/null || true; }

"$SSL" genpkey -algorithm ed25519 -out "$W/key.pem"
LIFE_TEST_UPDATE_KEY="$("$SSL" pkey -in "$W/key.pem" -pubout -outform DER | tail -c 32 | base64)"
export LIFE_TEST_UPDATE_KEY LIFE_TEST_UPDATE_URL=http://127.0.0.1:18999/
for V in 7.0.1 7.0.2 7.0.3; do
  LIFE_BUILD_VERSION=$V cargo build --locked --config profile.dev.debug=false --target-dir "$W/target"
  mkdir -p "$W/$V" && cp "$W/target/debug/lemon-life-monitoring$X" "$W/$V/"
done
# 7.0.3 改坏建表语句：能报版本号，但一启动就退出
"$PY" - "$W/7.0.3/lemon-life-monitoring$X" <<'PYEOF'
import sys
p = sys.argv[1]; b = open(p, 'rb').read()
assert b.count(b'CREATE TABLE IF NOT EXISTS kv') >= 1
open(p, 'wb').write(b.replace(b'CREATE TABLE IF NOT EXISTS kv', b'CREATE TABLX IF NOT EXISTS kv'))
PYEOF
[ "${RUNNER_OS:-}" != macOS ] || codesign -f -s - "$W/7.0.3/lemon-life-monitoring"

publish() { # 版本 清单签名用的内容
  local D="$SITE/$1" N="lemon-life-monitoring-$1-$PLAT"; mkdir -p "$D"
  if [ -n "$X" ]; then (cd "$W/$1" && 7z a -bso0 "$D/$N.zip" "lemon-life-monitoring$X"); else COPYFILE_DISABLE=1 tar -C "$W/$1" -czf "$D/$N.tar.gz" lemon-life-monitoring; fi
  (cd "$D" && sha256() { if command -v sha256sum >/dev/null; then sha256sum "$@"; else shasum -a 256 "$@"; fi; }; sha256 "$N".* > SHA256SUMS.txt)
  "$SSL" pkeyutl -sign -inkey "$W/key.pem" -rawin -in "$D/SHA256SUMS.txt" -out "$W/sig"
  base64 < "$W/sig" | tr -d '\r\n' > "$D/SHA256SUMS.txt.sig"
  echo "{\"version\":\"$1\"}" > "$SITE/current.json"
}
wait_for() { # 说明 秒数 状态里要出现的内容
  local END=$((SECONDS + $2))
  until state | grep -q "$3"; do
    [ $SECONDS -lt $END ] || { echo "等不到：$1" >&2; state >&2; exit 1; }
    sleep 1
  done
  echo "通过：$1（${SECONDS}s）"
}

(cd "$SITE" && exec "$PY" -m http.server 18999 --bind 127.0.0.1) >"$W/http.log" 2>&1 &
HTTP=$!
trap 'kill $HTTP 2>/dev/null || true' EXIT
echo '{}' > "$SITE/current.json"
curl -fsS --retry 30 --retry-delay 2 --retry-all-errors --connect-timeout 3 -o /dev/null "${LIFE_TEST_UPDATE_URL}current.json" # Mac 上 Python 起得慢

$S "$W/7.0.1/lemon-life-monitoring$X" install-service
sleep 4
post login '{"password":"smoke-123"}' | grep '"ok":true'
wait_for "旧版本在运行" 20 '"version":"7.0.1"'

publish 7.0.2
echo AAAA > "$SITE/7.0.2/SHA256SUMS.txt.sig"
post call '{"method":"update.install"}' >/dev/null
wait_for "签名不对的拒收" 30 '发布签名无效'
state | grep -q '"version":"7.0.1"'

publish 7.0.2
post call '{"method":"update.install"}' >/dev/null
wait_for "换上新版本并自己重启，登录还在" 90 '"version":"7.0.2"'
state | grep -q '"name":"smoke"'
sleep 65 # 连续运行一分钟才算装好

publish 7.0.3
post call '{"method":"update.install"}' >/dev/null
sleep 8
wait_for "起不来的版本自动换回" 150 '"version":"7.0.2"'
post call '{"method":"update.install"}' >/dev/null
wait_for "换回后不再装它" 30 '装过一次但起不来'

$S "$W/7.0.1/lemon-life-monitoring$X" uninstall-service
echo "更新检查通过"
