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
npm run tauri build
$code = $LASTEXITCODE
Pop-Location
Write-Output "tauri build exit code: $code"
exit $code
