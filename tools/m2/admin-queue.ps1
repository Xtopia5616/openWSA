# 管理员命令队列：在一个“以管理员身份运行”的 PowerShell 里启动，
# 之后由代理（DSH 会话）把 *.queued 脚本放进队列目录，逐条在本窗口的权限下执行。
#
#   pwsh -NoProfile -ExecutionPolicy Bypass -File <仓库>\tools\m2\admin-queue.ps1
#
# 约定：
#   .m2\admin-queue\<名字>.queued   —— 代理写入的 PowerShell 脚本（UTF-8）
#   执行时先改名成 .ps1 再跑，输出写到 <名字>.out，脚本改名为 .done
#   心跳写在 .m2\admin-queue\heartbeat.txt（每 2 秒），日志 admin-queue.log
#
# 安全：这个目录等价于一个管理员 shell。停止方式就是关掉这个窗口（或 Ctrl+C）。

$ErrorActionPreference = 'Continue'
$root = Resolve-Path (Join-Path $PSScriptRoot '..\..')
$queue = Join-Path $root '.m2\admin-queue'
$work = Join-Path $queue 'work'
New-Item -ItemType Directory -Force $queue, $work | Out-Null
$log = Join-Path $queue 'admin-queue.log'

function Write-QueueLog([string]$text) {
    $line = '{0} {1}' -f (Get-Date -Format 'yyyy-MM-dd HH:mm:ss'), $text
    Add-Content -LiteralPath $log -Value $line -Encoding utf8
    Write-Host $line
}

Write-QueueLog ("watcher started pid=$PID user=$env:USERNAME elevated=" + (
        [Security.Principal.WindowsPrincipal]::new(
            [Security.Principal.WindowsIdentity]::GetCurrent()
        ).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) + " queue=$queue")

# 夜里跑 VM：不要息屏、不要待机（锁屏会导致窗口截图拿不到内容）
powercfg /change monitor-timeout-ac 0 2>$null | Out-Null
powercfg /change standby-timeout-ac 0 2>$null | Out-Null
Write-QueueLog 'powercfg: monitor/standby timeout disabled for this session'

while ($true) {
    Set-Content -LiteralPath (Join-Path $queue 'heartbeat.txt') -Value (Get-Date -Format 'yyyy-MM-dd HH:mm:ss') -Encoding utf8
    $jobs = @(Get-ChildItem -LiteralPath $queue -Filter '*.queued' -File -ErrorAction SilentlyContinue |
        Sort-Object Name)
    foreach ($job in $jobs) {
        $name = [IO.Path]::GetFileNameWithoutExtension($job.Name)      # foo.ps1.queued -> foo.ps1
        $script = Join-Path $work ("{0}-{1}" -f (Get-Date -Format 'HHmmss'), $name)
        $outFile = Join-Path $queue ([IO.Path]::GetFileNameWithoutExtension($name) + '.out')
        try {
            Move-Item -LiteralPath $job.FullName -Destination $script -Force
            Write-QueueLog "run $name -> $script"
            $output = & pwsh -NoProfile -NonInteractive -ExecutionPolicy Bypass -File $script 2>&1 | Out-String
            $code = $LASTEXITCODE
        } catch {
            $output = $_ | Out-String
            $code = -1
        }
        ("exit={0}`n{1}" -f $code, $output) | Set-Content -LiteralPath $outFile -Encoding utf8
        $done = Join-Path $queue ("{0}.done" -f [IO.Path]::GetFileNameWithoutExtension($name))
        Move-Item -LiteralPath $script -Destination $done -Force -ErrorAction SilentlyContinue
        Write-QueueLog ("done {0} exit={1}" -f $name, $code)
    }
    Start-Sleep -Seconds 2
}
