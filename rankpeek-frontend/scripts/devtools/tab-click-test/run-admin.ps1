# 以管理员身份启动实验（UIPI 对照：游戏是提权跑的，我们也提权才能可靠读键）
$ErrorActionPreference = 'Stop'
$here = Split-Path -Parent $MyInvocation.MyCommand.Path
$exe = (Resolve-Path (Join-Path $here '..\..\..\node_modules\electron\dist\electron.exe')).Path
$main = Join-Path $here 'main.js'
$mode = if ($args.Count -ge 1 -and $args[0]) { $args[0] } else { 'A' }
$secs = if ($args.Count -ge 2 -and $args[1]) { $args[1] } else { '1800' }

# 用 cmd 包一层：提权后的进程也要清掉 ELECTRON_RUN_AS_NODE，否则 electron 会当普通 node 跑
$inner = 'set ELECTRON_RUN_AS_NODE= && set ELECTRON_NO_ATTACH_CONSOLE= && "' + $exe + '" "' + $main + '" --mode=' + $mode + ' --seconds=' + $secs
Write-Host '以管理员身份启动：' $exe
Write-Host '参数：--mode=' $mode ' --seconds=' $secs
Start-Process -FilePath 'cmd.exe' -ArgumentList @('/c', $inner) -Verb RunAs
