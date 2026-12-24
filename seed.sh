#!/usr/bin/env bash
# 一次性重置并导入毕业论文示例测试数据：清空数据库全部业务表后重新导入。
# 用法：bash seed.sh [可选参数 --url ... --file ...]
# 预计耗时：首次运行含编译约 10～60 秒，纯数据导入通常 2～10 秒（较慢机器可能更久）。

set -euo pipefail
cd "$(dirname "$0")"

echo "[seed] 本操作会清空当前数据库的全部业务数据并重新导入示例测试数据。"
echo "[seed] 请先停止正在运行的服务（run.sh / run.ps1），避免导入期间发生并发写入。"
echo "[seed] 预计耗时：首次运行含编译约 10～60 秒，纯数据导入通常 2～10 秒（较慢机器可能更久）。"
echo "[seed] 这是一次性操作，运行配置不会启用自动导入。"

# 读取 .env 中的数据库连接串（已设置的环境变量优先）。
if [ -f .env ]; then
  while IFS='=' read -r key value; do
    key="$(printf '%s' "$key" | tr -d '[:space:]')"
    [ "$key" = "DATABASE_URL" ] || continue
    value="$(printf '%s' "$value" | sed -e 's/^["'"'"']//' -e 's/["'"'"']$//')"
    if [ -z "${DATABASE_URL:-}" ] && [ -n "$value" ]; then
      export DATABASE_URL="$value"
    fi
  done < .env
fi

cargo run -p xtask -- import-seed "$@"
