# 构建 RankPeek Rust 版 NSIS 安装器（离线可复现）
#
# 依赖：makensis 来自 electron-builder 缓存（旧版打包时已下载，无需联网安装 NSIS）：
#   %LOCALAPPDATA%\electron-builder\Cache\nsis\nsis-3.0.4.1\Bin\makensis.exe
# 也可用 -MakeNsis 或环境变量 NSIS_MAKENSIS 指定。
#
# 用法：
#   . scripts\env.ps1
#   scripts\install-build.ps1 -Build                 # 先 cargo build 再打包
#   scripts\install-build.ps1 -Exe artifacts\delivery\<git7>-<sha8>\rankpeek.exe  # 包名自动推导 commit/deliveryId
#   scripts\install-build.ps1 -TestVariant           # 隔离测试变体：测试注册表键 + 沙箱快捷方式 + 不删计划任务
#
# 产物：installer\dist\RankPeek-Setup-<version>.exe + dist\build-info.json（含 EXE/安装器 SHA256、
#       git 提交、构建时间、makensis 版本），供交付证据链引用。
param(
    [string]$Exe = "",
    [string]$Version = "",
    [string]$OutDir = "installer\dist",
    [string]$MakeNsis = "",
    [string]$Commit = "",
    [string]$DeliveryId = "",
    [switch]$TestVariant,
    [switch]$Build,
    [switch]$KeepStaging
)

$ErrorActionPreference = "Stop"
$repo = Split-Path -Parent $PSScriptRoot
$sourceVersion = [regex]::Match((Get-Content -Raw (Join-Path $repo 'Cargo.toml')), '(?m)^version\s*=\s*"(\d+\.\d+\.\d+)"').Groups[1].Value
if (!$sourceVersion -or ($Version -and $Version -ne $sourceVersion)) { throw "Installer version must match Cargo.toml" }
$Version = $sourceVersion
Push-Location $repo
try {
    if ($Build) {
        Get-Command cargo -ErrorAction Stop | Out-Null
        & cargo build -p rp-app --release
        if ($LASTEXITCODE -ne 0) { throw "cargo build 失败（exit=$LASTEXITCODE）" }
    }
    if (-not $Exe) { $Exe = Join-Path $repo "target\release\rankpeek.exe" }
    if (-not (Test-Path -LiteralPath $Exe)) { throw "找不到交付 EXE：$Exe（先构建或传 -Exe）" }
    $exePath = (Resolve-Path -LiteralPath $Exe).Path

    $makensis = if ($MakeNsis) {
        $MakeNsis
    } else {
        $candidates = @(
            $env:NSIS_MAKENSIS,
            (Join-Path $env:LOCALAPPDATA "electron-builder\Cache\nsis\nsis-3.0.4.1\Bin\makensis.exe"),
            "C:\Program Files (x86)\NSIS\makensis.exe",
            "C:\Program Files\NSIS\makensis.exe"
        ) | Where-Object { $_ -and (Test-Path -LiteralPath $_) }
        $candidates | Select-Object -First 1
    }
    if (-not $makensis) {
        throw "找不到 makensis.exe：可设置 NSIS_MAKENSIS，或使用 electron-builder 缓存路径"
    }

    $buildDir = Join-Path $repo "installer\build"
    $stagingDir = Join-Path $buildDir "staging"
    New-Item -ItemType Directory -Force $stagingDir | Out-Null
    $stagingExe = Join-Path $stagingDir "rankpeek.exe"
    Copy-Item -LiteralPath $exePath -Destination $stagingExe -Force
    $exeHash = (Get-FileHash -Algorithm SHA256 -LiteralPath $stagingExe).Hash
    $exeSize = (Get-Item -LiteralPath $stagingExe).Length

    $icoPath = Join-Path $buildDir "rankpeek.ico"
    Copy-Item -LiteralPath (Join-Path $repo "crates\rp-app\assets\rankpeek.ico") -Destination $icoPath -Force

    # 交付包 ID：优先显式 -DeliveryId，其次从 -Exe 所在目录名 <git7>-<sha8> 推导；
    # commit 同理优先 -Commit，其次用包名 git7（避免 EXE 来自旧包、仓库 HEAD 已前进导致清单错标）。
    if (-not $DeliveryId) {
        $parentName = Split-Path -Leaf (Split-Path -Parent $exePath)
        if ($parentName -match '^([0-9a-f]{7})-([0-9a-f]{8})$') { $DeliveryId = $parentName }
    }
    if (-not $DeliveryId) { $DeliveryId = "unknown" }
    if (-not $Commit) {
        if ($DeliveryId -match '^([0-9a-f]{7})-') { $Commit = $matches[1] }
        else {
            $Commit = (& git -C $repo rev-parse --short=7 HEAD 2>$null)
            if (-not $Commit) { $Commit = "unknown" }
        }
    }
    $gitDirty = @(& git -C $repo status --porcelain 2>$null | Where-Object { $_ }).Count -gt 0
    $commit = $Commit
    $buildTime = (Get-Date).ToUniversalTime().ToString("yyyy-MM-ddTHH:mm:ssZ")
    $suffix = if ($TestVariant) { "-test" } else { "" }
    $outName = "RankPeek-Setup-$Version$suffix.exe"
    $resolvedOutDir = if ([IO.Path]::IsPathRooted($OutDir)) { $OutDir } else { Join-Path $repo $OutDir }
    New-Item -ItemType Directory -Force $resolvedOutDir | Out-Null
    $outRel = Join-Path "dist" $outName
    $outAbs = Join-Path $resolvedOutDir $outName

    # rankpeek.nsi 必须是 UTF-8 BOM（NSIS 3 用 BOM 判定 UTF-8；避免手工编辑后丢 BOM）
    $nsiPath = Join-Path $repo "installer\\rankpeek.nsi"
    $nsiText = [IO.File]::ReadAllText($nsiPath, [Text.Encoding]::UTF8)
    [IO.File]::WriteAllText($nsiPath, $nsiText, (New-Object System.Text.UTF8Encoding($true)))

    $defines = @(
        "/DVERSION=$Version",
        "/DSTAGING_EXE=build\staging\rankpeek.exe",
        "/DOUT_FILE=$outAbs",
        "/DEXE_SHA256=$exeHash",
        "/DCOMMIT=$commit",
        "/DDELIVERY_ID=$DeliveryId",
        "/DBUILD_TIME=$buildTime",
        "/DICON_PATH=build\rankpeek.ico"
    )
    # 测试变体：注册表键改写到 RankPeek-InstallTest（不污染真实 HKCU\Software\RankPeek/Uninstall），
    # 快捷方式写到 $INSTDIR\shortcuts-sandbox（仍走 CreateShortcut/卸载删除实际代码路径），不删计划任务。
    if ($TestVariant) { $defines += @("/DTEST_REGISTRY", "/DSHORTCUTS_SANDBOX", "/DSKIP_TASK_CLEANUP") }

    Push-Location (Join-Path $repo "installer")
    try {
        & $makensis @defines "rankpeek.nsi"
        if ($LASTEXITCODE -ne 0) { throw "makensis 失败（exit=$LASTEXITCODE）" }
    } finally {
        Pop-Location
    }
    if (-not (Test-Path -LiteralPath $outAbs)) { throw "makensis 未产出预期文件：$outAbs" }
    $installerHash = (Get-FileHash -Algorithm SHA256 -LiteralPath $outAbs).Hash
    $installerSize = (Get-Item -LiteralPath $outAbs).Length
    $makensisVersion = (& $makensis /VERSION 2>$null | Select-Object -First 1)

    $info = [ordered]@{
        product = "RankPeek"
        version = $Version
        variant = if ($TestVariant) { "test" } else { "release" }
        commit = $commit
        deliveryId = $DeliveryId
        gitDirty = $gitDirty
        buildTimeUtc = $buildTime
        sourceExePath = $exePath
        sourceExeSize = $exeSize
        sourceExeSha256 = $exeHash
        installerPath = $outAbs
        installerSize = $installerSize
        installerSha256 = $installerHash
        makensisPath = $makensis
        makensisVersion = "$makensisVersion".Trim()
        testRegistry = [bool]$TestVariant
        shortcutsMode = if ($TestVariant) { "sandbox" } else { "desktop+startmenu" }
        defines = $defines
    }
    $infoPath = Join-Path $resolvedOutDir "build-info.json"
    $info | ConvertTo-Json -Depth 4 | Set-Content -Encoding UTF8 $infoPath

    if (-not $KeepStaging) {
        Remove-Item -Recurse -Force $stagingDir -ErrorAction SilentlyContinue
    }

    Write-Host "INSTALLER_OK"
    Write-Host ("  exe       : {0}" -f $exePath)
    Write-Host ("  exeSha256 : {0}  size={1}" -f $exeHash, $exeSize)
    Write-Host ("  installer : {0}" -f $outAbs)
    Write-Host ("  insSha256 : {0}  size={1}" -f $installerHash, $installerSize)
    Write-Host ("  commit    : {0}  deliveryId={1}  gitDirty={2}  builtAt={3}" -f $commit, $DeliveryId, $gitDirty, $buildTime)
    Write-Host ("  makensis  : {0} ({1})" -f $makensis, "$makensisVersion".Trim())
    Write-Host ("  info      : {0}" -f $infoPath)
} finally {
    Pop-Location
}