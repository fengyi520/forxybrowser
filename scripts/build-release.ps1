$ErrorActionPreference = "Stop"
Push-Location "E:\forxybrowser"

# 出包 = 构建 + 自检两步。构建交给 scripts/build-tauri.cjs（CommonJS），
# 不在这里直接 `npm run tauri build`，原因见那个文件头部：tauri CLI 执行
# beforeBuildCommand 时会丢 PATH，子进程报「'npm' 不是内部或外部命令」。
#
# 另一个本机特性：原生进程常常「提前返回」，日志读到 0 字节并不是失败。
# 所以这里必须**在同一次调用内**轮询 .done 文件，不能起完就走 —— 调用一结束，
# 子进程会被一起回收，构建直接中断（表现：日志停在 "tauri build 开始"）。
$node = "C:\Users\Administrator\.workbuddy\binaries\node\versions\22.22.2-6\node.exe"
if (-not (Test-Path $node)) {
  $node = (Get-Command node -ErrorAction SilentlyContinue).Source
}
if (-not $node) { throw "找不到 node.exe" }

$done = "E:\forxybrowser\_build.done"
if (Test-Path $done) { Remove-Item $done -Force }

Write-Output "[build] 启动 scripts/build-tauri.cjs"
& $node "E:\forxybrowser\scripts\build-tauri.cjs"

$deadline = (Get-Date).AddMinutes(30)
while (-not (Test-Path $done)) {
  if ((Get-Date) -gt $deadline) {
    Write-Output "[build] 超时：30 分钟内没有写出 _build.done"
    Pop-Location
    exit 1
  }
  Start-Sleep -Seconds 5
}
$code = [int]([System.IO.File]::ReadAllText($done))
Write-Output "tauri build exit code: $code"

# ---- 出包自检：exe 里必须嵌着当前 dist 的入口 chunk ----
#
# 为什么非要校验：tauri-build 收不到 TAURI_ENV_* 时会按 dev 编译（rustc 命令行
# 带 `--cfg dev`），dev 模式**不嵌入** frontendDist，运行时去连 devUrl；而
# `tauri bundle` 见 exe 已存在不会重编，于是把 dev exe 原样打进安装包 ——
# 用户装完看到的就是「127.0.0.1 拒绝连接 / ERR_CONNECTION_REFUSED」。
# 这条路真走过一次，所以必须在出包后硬校验，而不是靠"这次应该没问题"。
#
# 判据只有一条：exe 里能不能搜到当前 dist 的 `index-<hash>.js`。
# 曾经用「dev exe 含 127.0.0.1:1420」当第二条判据 —— 实测是错的：release exe
# 里同样能搜到那个串（tauri.conf.json 的 build.devUrl 会随 Config 一起编进
# 二进制），拿它当判据只会每次误报。
$exe = "E:\forxybrowser\src-tauri\target\release\forxybrowser.exe"
$distAssets = "E:\forxybrowser\dist\assets"

if ($code -ne 0) {
  Write-Output "[self-check] SKIP: 构建失败（exit $code），先看 _build.log"
  Pop-Location
  exit $code
}
if (-not (Test-Path $exe)) {
  Write-Output "[self-check] FAIL: 找不到 release exe: $exe"
  Pop-Location
  exit 1
}
$entry = Get-ChildItem $distAssets -Filter "index-*.js" -ErrorAction SilentlyContinue |
  Sort-Object LastWriteTime -Descending | Select-Object -First 1
if ($null -eq $entry) {
  Write-Output "[self-check] FAIL: dist/assets 下没有 index-*.js —— 前端没构建？"
  Pop-Location
  exit 1
}

$exeSize = [math]::Round((Get-Item $exe).Length / 1MB, 2)
# 45MB 的二进制转成 ASCII 串再搜（非 ASCII 字节会变成 '?'，不影响 ASCII 串匹配）。
$ascii = [System.Text.Encoding]::ASCII.GetString([System.IO.File]::ReadAllBytes($exe))
$hasEntry = $ascii.Contains($entry.Name)
$ascii = $null

Write-Output "[self-check] exe=$exeSize MB entry=$($entry.Name) embedded=$hasEntry"

if (-not $hasEntry) {
  Write-Output @"
[self-check] FAIL: 安装包里的 exe 是 dev 构建（没有嵌入 $($entry.Name)）。
  这版装到用户机上会显示「127.0.0.1 拒绝连接 / ERR_CONNECTION_REFUSED」。
  修复：cargo clean -p forxybrowser --release，然后重跑本脚本（必须走 tauri build，
  不能直接用 cargo build --release 代替 —— 那样 tauri-build 拿不到 TAURI_ENV_*）。
"@
  Pop-Location
  exit 1
}

$setup = Get-ChildItem "E:\forxybrowser\src-tauri\target\release\bundle\nsis" -Filter "*.exe" -ErrorAction SilentlyContinue |
  Sort-Object LastWriteTime -Descending | Select-Object -First 1
if ($setup) {
  Write-Output "[self-check] installer=$($setup.Name) $([math]::Round($setup.Length / 1MB, 2)) MB"
}

Write-Output "[self-check] OK"
Pop-Location
exit 0
