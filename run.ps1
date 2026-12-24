# 一键启动示例系统：编译/启动服务，并打开管理端、教师端与学生端网站。
# 用法：在仓库根目录执行 .\run.ps1，停止服务按 Ctrl+C。

$ErrorActionPreference = 'Stop'
Set-Location -LiteralPath $PSScriptRoot

# 读取 .env 中的端口配置（已设置的环境变量优先）。
if (Test-Path -LiteralPath '.env') {
    foreach ($line in Get-Content -LiteralPath '.env') {
        $text = $line.Trim()
        if ([string]::IsNullOrWhiteSpace($text) -or $text.StartsWith('#')) { continue }
        $pos = $text.IndexOf('=')
        if ($pos -lt 1) { continue }
        $key = $text.Substring(0, $pos).Trim()
        $value = $text.Substring($pos + 1).Trim().Trim('"', "'")
        if (-not [Environment]::GetEnvironmentVariable($key)) {
            [Environment]::SetEnvironmentVariable($key, $value)
        }
    }
}

# 从 config.toml 读取 [server] 监听配置（已设置的环境变量优先）。
function Get-CfgValue([string]$Section, [string]$Key, [string]$Fallback) {
    if (-not (Test-Path -LiteralPath 'config.toml')) { return $Fallback }
    $active = $false
    foreach ($line in Get-Content -LiteralPath 'config.toml') {
        $text = $line.Trim()
        if ($text.StartsWith('[')) {
            $active = ($text -eq "[$Section]")
            continue
        }
        if ($active -and $text -match "^$([regex]::Escape($Key))\s*=\s*(.+)$") {
            return $Matches[1].Trim().Trim('"', "'")
        }
    }
    return $Fallback
}

$adminHost = if ($env:IMS_HOST) { $env:IMS_HOST } else { Get-CfgValue 'server' 'admin_host' '127.0.0.1' }
$adminPort = if ($env:IMS_PORT) { $env:IMS_PORT } else { Get-CfgValue 'server' 'admin_port' '8080' }
$teacherHost = if ($env:IMS_TEACHER_HOST) { $env:IMS_TEACHER_HOST } else { Get-CfgValue 'server' 'teacher_host' $adminHost }
$teacherPort = if ($env:IMS_TEACHER_PORT) { $env:IMS_TEACHER_PORT } else { Get-CfgValue 'server' 'teacher_port' '8081' }
$studentHost = if ($env:IMS_STUDENT_HOST) { $env:IMS_STUDENT_HOST } else { Get-CfgValue 'server' 'student_host' $adminHost }
$studentPort = if ($env:IMS_STUDENT_PORT) { $env:IMS_STUDENT_PORT } else { Get-CfgValue 'server' 'student_port' '8082' }

$adminUrl = "http://${adminHost}:${adminPort}"
$teacherUrl = "http://${teacherHost}:${teacherPort}"
$studentUrl = "http://${studentHost}:${studentPort}"
$mergeMode = (Get-CfgValue 'server' 'merge_mode' 'separated').ToLowerInvariant()
if ($mergeMode -notin @('separated', 'portal', 'all')) { $mergeMode = 'separated' }

function Build-WebIfNeeded([string]$Dir, [string]$Label, [string]$Mount = '') {
    $base = if ($Mount) { "/$Mount/" } else { '/' }
    $index = Join-Path $Dir 'dist/index.html'
    if ((Test-Path -LiteralPath $index) -and (Select-String -LiteralPath $index -SimpleMatch "src=`"$base" -Quiet)) { return }
    Write-Host "[run] 正在构建${Label}页面…"
    if (-not (Test-Path -LiteralPath (Join-Path $Dir 'node_modules'))) {
        npm --prefix $Dir install
        if ($LASTEXITCODE -ne 0) { throw "${Label}依赖安装失败" }
    }
    $env:IMS_PORTAL_MOUNT = $Mount
    try {
        npm --prefix $Dir run build
    } finally {
        Remove-Item Env:IMS_PORTAL_MOUNT -ErrorAction SilentlyContinue
    }
    if ($LASTEXITCODE -ne 0) { throw "${Label}页面构建失败" }
}

Write-Host '[run] 检查前端构建产物…'
switch ($mergeMode) {
    'all' {
        Build-WebIfNeeded 'web' '管理端' 'admin'
        Build-WebIfNeeded 'web/teacher' '教师端' 'teacher'
        Build-WebIfNeeded 'web/student' '学生端' 'student'
    }
    'portal' {
        Build-WebIfNeeded 'web' '管理端' ''
        Build-WebIfNeeded 'web/teacher' '教师端' 'teacher'
        Build-WebIfNeeded 'web/student' '学生端' 'student'
    }
    default {
        Build-WebIfNeeded 'web' '管理端' ''
        Build-WebIfNeeded 'web/teacher' '教师端' ''
        Build-WebIfNeeded 'web/student' '学生端' ''
    }
}
if ((Get-CfgValue 'server' 'vue_shell_enabled' 'false') -eq 'true') {
    Build-WebIfNeeded 'web/vue-shell' '页面模板示例' ''
}

Write-Host '[run] 正在编译服务端…'
cargo build -p ims-server
if ($LASTEXITCODE -ne 0) { throw '服务端编译失败' }

$bin = 'target/debug/ims-server.exe'
if (-not (Test-Path -LiteralPath $bin)) { $bin = 'target/debug/ims-server' }

Write-Host '[run] 正在启动服务端…'
$proc = Start-Process -FilePath $bin -PassThru -NoNewWindow

try {
    $ready = $false
    for ($i = 0; $i -lt 60; $i++) {
        if ($proc.HasExited) {
            throw "服务已退出（退出码 $($proc.ExitCode)），请检查上方日志或 config.toml 数据库配置"
        }
        try {
            $null = Invoke-RestMethod -Uri "${adminUrl}/api/health" -TimeoutSec 1
            $ready = $true
            break
        } catch {
            Start-Sleep -Milliseconds 500
        }
    }
    if (-not $ready) { throw '服务启动超时，请检查 config.toml 数据库配置' }

    switch ($mergeMode) {
        'all' {
            Write-Host "[run] 统一入口：$adminUrl（请选择登录身份）"
            Write-Host "[run] 管理员系统：${adminUrl}/admin/"
            Write-Host "[run] 教师系统：${adminUrl}/teacher/"
            Write-Host "[run] 学生系统：${adminUrl}/student/"
            Write-Host '[run] 正在打开浏览器…'
            Start-Process $adminUrl
        }
        'portal' {
            Write-Host "[run] 管理端：$adminUrl"
            Write-Host "[run] 用户端选择页：$teacherUrl"
            Write-Host "[run] 教师系统：${teacherUrl}/teacher/"
            Write-Host "[run] 学生系统：${teacherUrl}/student/"
            Write-Host '[run] 正在打开浏览器…'
            Start-Process $adminUrl
            Start-Process $teacherUrl
        }
        default {
            Write-Host "[run] 管理端：$adminUrl"
            Write-Host "[run] 教师端：$teacherUrl"
            Write-Host "[run] 学生端：$studentUrl"
            Write-Host '[run] 正在打开浏览器…'
            Start-Process $adminUrl
            Start-Process $teacherUrl
            Start-Process $studentUrl
        }
    }
    Write-Host '[run] 服务运行中，按 Ctrl+C 停止。'

    while (-not $proc.HasExited) {
        Start-Sleep -Milliseconds 500
    }
} finally {
    if (-not $proc.HasExited) {
        Write-Host '[run] 正在停止服务…'
        Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue
    }
}
