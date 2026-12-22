#!/usr/bin/env bash
# 一键交叉编译 Android 原生核心 .so（cargo-ndk，API 21，arm64-v8a + armeabi-v7a）
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

if ! command -v cargo-ndk >/dev/null 2>&1; then
  echo "未找到 cargo-ndk，请先安装：cargo install cargo-ndk" >&2
  exit 1
fi

if [ -z "${ANDROID_NDK_HOME:-}" ]; then
  SDK="${ANDROID_HOME:-${ANDROID_SDK_ROOT:-}}"
  if [ -n "$SDK" ] && [ -d "$SDK/ndk" ]; then
    NDK_DIR="$(ls -1 "$SDK/ndk" | sort -V | tail -n 1)"
    export ANDROID_NDK_HOME="$SDK/ndk/$NDK_DIR"
    echo "ANDROID_NDK_HOME=$ANDROID_NDK_HOME"
  fi
fi

INSTALLED="$(rustup target list --installed)"
for target in aarch64-linux-android armv7-linux-androideabi; do
  if ! printf '%s\n' "$INSTALLED" | grep -qx "$target"; then
    echo "缺少 Rust 目标 $target，请先执行：rustup target add aarch64-linux-android armv7-linux-androideabi" >&2
    exit 1
  fi
done

OUT_DIR="$ROOT/android/app/src/main/jniLibs"
mkdir -p "$OUT_DIR"

cargo ndk -t armeabi-v7a -t arm64-v8a -P 21 -o "$OUT_DIR" build --release -p vibemote-android

find "$OUT_DIR" -name libvibemote_android.so -printf '%p  %k KB\n'
