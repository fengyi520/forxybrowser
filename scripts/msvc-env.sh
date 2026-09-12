#!/bin/bash
# forxybrowser MSVC 构建环境（Git Bash 内 source 使用）
# 用法: source scripts/msvc-env.sh && cargo build
MSVC_ROOT="/c/Program Files (x86)/Microsoft Visual Studio/2019/BuildTools/VC/Tools/MSVC/14.29.30133"
WINSDK="/c/Program Files (x86)/Windows Kits/10"
SDK_VER="10.0.19041.0"

export PATH="$MSVC_ROOT/bin/Hostx64/x64:$WINSDK/bin/$SDK_VER/x64:$PATH"

export INCLUDE='C:\Program Files (x86)\Microsoft Visual Studio\2019\BuildTools\VC\Tools\MSVC\14.29.30133\include;C:\Program Files (x86)\Windows Kits\10\Include\10.0.19041.0\ucrt;C:\Program Files (x86)\Windows Kits\10\Include\10.0.19041.0\um;C:\Program Files (x86)\Windows Kits\10\Include\10.0.19041.0\shared;C:\Program Files (x86)\Windows Kits\10\Include\10.0.19041.0\winrt;C:\Program Files (x86)\Windows Kits\10\Include\10.0.19041.0\cppwinrt'

export LIB='C:\Program Files (x86)\Microsoft Visual Studio\2019\BuildTools\VC\Tools\MSVC\14.29.30133\lib\x64;C:\Program Files (x86)\Windows Kits\10\Lib\10.0.19041.0\ucrt\x64;C:\Program Files (x86)\Windows Kits\10\Lib\10.0.19041.0\um\x64'

echo "[msvc-env] MSVC 14.29.30133 + WinSDK $SDK_VER loaded (host x64)"
