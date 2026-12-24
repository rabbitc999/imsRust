# 一次性重置并导入毕业论文示例测试数据：清空数据库全部业务表后重新导入。
# 用法：.\seed.ps1（可附加 -url / -file 等参数透传给导入程序）
# 预计耗时：首次运行含编译约 10～60 秒，纯数据导入通常 2～10 秒（较慢机器可能更久）。

$ErrorActionPreference = 'Stop'
Set-Location -LiteralPath $PSScriptRoot

Write-Host '[seed] 本操作会清空当前数据库的全部业务数据并重新导入示例测试数据。'
Write-Host '[seed] 请先停止正在运行的服务（run.ps1 / run.sh），避免导入期间发生并发写入。'
Write-Host '[seed] 预计耗时：首次运行含编译约 10～60 秒，纯数据导入通常 2～10 秒（较慢机器可能更久）。'
Write-Host '[seed] 这是一次性操作，运行配置不会启用自动导入。'

# 读取 .env 中的数据库连接串（已设置的环境变量优先）。
if (Test-Path -LiteralPath '.env') {
    foreach ($line in Get-Content -LiteralPath '.env') {
        $text = $line.Trim()
        if ([string]::IsNullOrWhiteSpace($text) -or $text.StartsWith('#')) { continue }
        $pos = $text.IndexOf('=')
        if ($pos -lt 1) { continue }
        $key = $text.Substring(0, $pos).Trim()
        if ($key -ne 'DATABASE_URL') { continue }
        $value = $text.Substring($pos + 1).Trim().Trim('"', "'")
        if (-not $env:DATABASE_URL -and -not [string]::IsNullOrWhiteSpace($value)) {
            $env:DATABASE_URL = $value
        }
    }
}

cargo run -p xtask -- import-seed @args
if ($LASTEXITCODE -ne 0) { throw "示例数据导入失败（退出码 $LASTEXITCODE）" }
