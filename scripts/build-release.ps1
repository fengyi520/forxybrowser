$ErrorActionPreference = "Stop"
$MSVC = "C:\Program Files (x86)\Microsoft Visual Studio\2019\BuildTools\VC\Tools\MSVC\14.29.30133"
$WINSDK = "C:\Program Files (x86)\Windows Kits\10"
$SDK = "10.0.19041.0"
if (-not (Test-Path $MSVC)) { throw "MSVC not found: $MSVC" }
$env:PATH = "$MSVC\bin\Hostx64\x64;$WINSDK\bin\$SDK\x64;$env:PATH"
$env:INCLUDE = "$MSVC\include;$WINSDK\Include\$SDK\ucrt;$WINSDK\Include\$SDK\um;$WINSDK\Include\$SDK\shared;$WINSDK\Include\$SDK\winrt;$WINSDK\Include\$SDK\cppwinrt"
$env:LIB = "$MSVC\lib\x64;$WINSDK\Lib\$SDK\ucrt\x64;$WINSDK\Lib\$SDK\um\x64"
Write-Output "[msvc-env] MSVC 14.29.30133 + WinSDK $SDK loaded (host x64)"
Push-Location "E:\forxybrowser"
# stderr 必须并进 stdout（外层用 `> log` 落盘），不能让 cargo / cl.exe 的
# stderr 走管道：管道下游一旦不读，缓冲写满后 cl.exe 会阻塞在写 stderr 上，
# 表现为 cl 启动即 0 CPU、cargo 无限等待（实测卡 20+ 分钟无产物）。
# 直接用 `2>&1` 需要先放宽 ErrorActionPreference —— Stop 会把原生命令的
# stderr 当成终止性错误（旧坑），两者必须配套改。
$ErrorActionPreference = "Continue"
npm run tauri build 2>&1
$code = $LASTEXITCODE
$ErrorActionPreference = "Stop"
Pop-Location
Write-Output "tauri build exit code: $code"
exit $code
