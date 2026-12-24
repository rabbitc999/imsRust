#!/usr/bin/env bash
# 一键启动示例系统：编译/启动服务，并在浏览器中打开管理端、教师端与学生端。
# 用法：在仓库根目录执行 bash run.sh，停止服务按 Ctrl+C。

set -euo pipefail
cd "$(dirname "$0")"

# 读取 .env 中的端口配置（环境变量优先）。
if [ -f .env ]; then
  while IFS='=' read -r key value; do
    key="$(printf '%s' "$key" | tr -d '[:space:]')"
    [ -z "$key" ] && continue
    case "$key" in \#*) continue ;; esac
    value="$(printf '%s' "$value" | sed -e 's/^["'"'"']//' -e 's/["'"'"']$//')"
    if [ -z "${!key:-}" ]; then
      export "$key=$value"
    fi
  done < .env
fi

# 从 config.toml 读取 [server] 监听配置（环境变量优先）。
cfg_get() {
  local section="$1" key="$2" fallback="$3"
  if [ ! -f config.toml ]; then
    printf '%s' "$fallback"
    return
  fi
  awk -v sec="$section" -v k="$key" -v def="$fallback" '
    /^[[:space:]]*\[/ { gsub(/[[:space:]]/, "", $0); active = ($0 == "[" sec "]"); next }
    active && $0 ~ "^[[:space:]]*" k "[[:space:]]*=" {
      sub(/^[^=]*=/, "", $0)
      gsub(/^[[:space:]]+|[[:space:]]+$/, "", $0)
      gsub(/^"/, "", $0)
      gsub(/"$/, "", $0)
      print $0
      found = 1
      exit
    }
    END { if (!found) print def }
  ' config.toml
}

ADMIN_HOST="${IMS_HOST:-$(cfg_get server admin_host 127.0.0.1)}"
ADMIN_PORT="${IMS_PORT:-$(cfg_get server admin_port 8080)}"
TEACHER_HOST="${IMS_TEACHER_HOST:-$(cfg_get server teacher_host "$ADMIN_HOST")}"
TEACHER_PORT="${IMS_TEACHER_PORT:-$(cfg_get server teacher_port 8081)}"
STUDENT_HOST="${IMS_STUDENT_HOST:-$(cfg_get server student_host "$ADMIN_HOST")}"
STUDENT_PORT="${IMS_STUDENT_PORT:-$(cfg_get server student_port 8082)}"

ADMIN_URL="http://${ADMIN_HOST}:${ADMIN_PORT}"
TEACHER_URL="http://${TEACHER_HOST}:${TEACHER_PORT}"
STUDENT_URL="http://${STUDENT_HOST}:${STUDENT_PORT}"
MERGE_MODE="$(cfg_get server merge_mode separated | tr '[:upper:]' '[:lower:]')"
case "$MERGE_MODE" in
  portal|all) ;;
  *) MERGE_MODE="separated" ;;
esac

# 打开系统默认浏览器。
open_browser() {
  local url="$1"
  case "$(uname -s)" in
    MINGW*|MSYS*|CYGWIN*)
      cmd.exe /c start "" "$url" >/dev/null 2>&1 || true
      ;;
    Darwin)
      open "$url" >/dev/null 2>&1 || true
      ;;
    *)
      xdg-open "$url" >/dev/null 2>&1 || true
      ;;
  esac
}

# 首次运行或页面挂载位置变化时准备前端构建产物。
build_web_if_needed() {
  local dir="$1" label="$2" mount="${3:-}"
  local base="/"
  [ -n "$mount" ] && base="/${mount}/"
  local index="$dir/dist/index.html"
  if [ -f "$index" ] && grep -q "src=\"${base}assets/" "$index" 2>/dev/null; then
    return
  fi
  echo "[run] 正在构建${label}页面…"
  if [ ! -d "$dir/node_modules" ]; then
    npm --prefix "$dir" install
  fi
  IMS_PORTAL_MOUNT="$mount" npm --prefix "$dir" run build
}

echo "[run] 检查前端构建产物…"
case "$MERGE_MODE" in
  all)
    build_web_if_needed "web" "管理端" "admin"
    build_web_if_needed "web/teacher" "教师端" "teacher"
    build_web_if_needed "web/student" "学生端" "student"
    ;;
  portal)
    build_web_if_needed "web" "管理端" ""
    build_web_if_needed "web/teacher" "教师端" "teacher"
    build_web_if_needed "web/student" "学生端" "student"
    ;;
  *)
    build_web_if_needed "web" "管理端" ""
    build_web_if_needed "web/teacher" "教师端" ""
    build_web_if_needed "web/student" "学生端" ""
    ;;
esac
if [ "$(cfg_get server vue_shell_enabled false)" = "true" ]; then
  build_web_if_needed "web/vue-shell" "Vue 示例壳" ""
fi

echo "[run] 正在编译服务端…"
cargo build -p ims-server

BIN="target/debug/ims-server"
case "$(uname -s)" in
  MINGW*|MSYS*|CYGWIN*) BIN="target/debug/ims-server.exe" ;;
esac

SERVER_PID=""
cleanup() {
  if [ -n "$SERVER_PID" ] && kill -0 "$SERVER_PID" 2>/dev/null; then
    echo ""
    echo "[run] 正在停止服务…"
    kill "$SERVER_PID" 2>/dev/null || true
    wait "$SERVER_PID" 2>/dev/null || true
  fi
}
trap cleanup EXIT INT TERM

echo "[run] 正在启动服务端…"
"$BIN" &
SERVER_PID=$!

# 等待健康检查通过后打开浏览器，避免页面提示无法连接。
ready=0
for _ in $(seq 1 60); do
  if ! kill -0 "$SERVER_PID" 2>/dev/null; then
    echo "[run] 服务已退出，请检查上方日志或 .env 数据库配置" >&2
    exit 1
  fi
  if curl -fsS "${ADMIN_URL}/api/health" >/dev/null 2>&1; then
    ready=1
    break
  fi
  sleep 0.5
done

if [ "$ready" -ne 1 ]; then
  echo "[run] 服务启动超时，请检查 .env 数据库配置" >&2
  exit 1
fi

case "$MERGE_MODE" in
  all)
    echo "[run] 统一入口：${ADMIN_URL}（请选择登录身份）"
    echo "[run] 管理员系统：${ADMIN_URL}/admin/"
    echo "[run] 教师系统：${ADMIN_URL}/teacher/"
    echo "[run] 学生系统：${ADMIN_URL}/student/"
    echo "[run] 正在打开浏览器…"
    open_browser "$ADMIN_URL"
    ;;
  portal)
    echo "[run] 管理端：${ADMIN_URL}"
    echo "[run] 用户端选择页：${TEACHER_URL}"
    echo "[run] 教师系统：${TEACHER_URL}/teacher/"
    echo "[run] 学生系统：${TEACHER_URL}/student/"
    echo "[run] 正在打开浏览器…"
    open_browser "$ADMIN_URL"
    open_browser "$TEACHER_URL"
    ;;
  *)
    echo "[run] 管理端：${ADMIN_URL}"
    echo "[run] 教师端：${TEACHER_URL}"
    echo "[run] 学生端：${STUDENT_URL}"
    echo "[run] 正在打开浏览器…"
    open_browser "$ADMIN_URL"
    open_browser "$TEACHER_URL"
    open_browser "$STUDENT_URL"
    ;;
esac
echo "[run] 服务运行中，按 Ctrl+C 停止。"

wait "$SERVER_PID"
