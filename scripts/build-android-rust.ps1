# 一键交叉编译 Android 原生核心 .so（cargo-ndk，API 21，arm64-v8a + armeabi-v7a）
# 用法：powershell -ExecutionPolicy Bypass -File scripts\build-android-rust.ps1
$ErrorActionPreference = "Stop"

$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

if (-not (Get-Command cargo-ndk -ErrorAction SilentlyContinue)) {
    Write-Error "未找到 cargo-ndk，请先安装：cargo install cargo-ndk"
    exit 1
}

if (-not $env:ANDROID_NDK_HOME) {
    $sdk = $env:ANDROID_HOME
    if (-not $sdk) { $sdk = $env:ANDROID_SDK_ROOT }
    if ($sdk) {
        $ndkRoot = Join-Path $sdk "ndk"
        if (Test-Path $ndkRoot) {
            $latest = Get-ChildItem $ndkRoot -Directory | Sort-Object Name -Descending | Select-Object -First 1
            if ($latest) {
                $env:ANDROID_NDK_HOME = $latest.FullName
                Write-Host "ANDROID_NDK_HOME = $($env:ANDROID_NDK_HOME)"
            }
        }
    }
}

$installed = (rustup target list --installed) -join " "
foreach ($target in @("aarch64-linux-android", "armv7-linux-androideabi")) {
    if ($installed -notmatch [regex]::Escape($target)) {
        Write-Error "缺少 Rust 目标 $target，请先执行：rustup target add aarch64-linux-android armv7-linux-androideabi"
        exit 1
    }
}

$outDir = Join-Path $root "android\app\src\main\jniLibs"
New-Item -ItemType Directory -Force -Path $outDir | Out-Null

cargo ndk -t armeabi-v7a -t arm64-v8a -P 21 -o $outDir build --release -p vibemote-android
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

Get-ChildItem $outDir -Recurse -Filter "libvibemote_android.so" | ForEach-Object {
    "{0}  {1:N1} KB" -f $_.FullName, ($_.Length / 1KB)
}
