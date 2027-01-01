#!/bin/bash
# SPDX-License-Identifier: GPL-3.0-or-later
#
# Builds the NativeMetal backend for iDroid into build/gpu/nativemetal:
#   lib/libpm4_a740.a  A740 PM4 IB emitter (C++, vendor/gpu/nativemetal/cpp/pm4-a740)
#   lib/libnativemetal.so  C ABI bridge + metal-plan + KGSL backend (Android arm64)
#   include/nm_idroid_bridge.h
#
# Uses /dev/kgsl-3d0 directly, so no DRM render-node SELinux exception, no
# Vulkan/Turnip/metal2vulkan dependency in this backend.
set -eu
. "$(dirname "$0")/../gpu/env.sh"
NM=$REPO/gpu/nativemetal
OUT=$GPU_OUT/nativemetal
T=aarch64-linux-android

mkdir -p "$OUT/lib" "$OUT/include" "$OUT/obj"

PM4_SRCS=(
  "$NM/cpp/pm4-a740/src/descriptors_a740.cpp"
  "$NM/cpp/pm4-a740/src/emitter.cpp"
  "$NM/cpp/pm4-a740/src/gmem_a740.cpp"
  "$NM/cpp/pm4-a740/src/ib_writer.cpp"
  "$NM/cpp/pm4-a740/src/sysmem_3d.cpp"
  "$NM/cpp/pm4-a740/src/ubwc_a740.cpp"
)
PM4_INC=(
  -I "$NM/cpp/pm4-a740/include"
  -I "$NM/schema/include"
  -I "$NM/cpp/pm4-a740/third_party/mesa-registers/generated"
)

echo "nativemetal: compiling pm4-a740 for $T"
OBJS=()
for src in "${PM4_SRCS[@]}"; do
  obj="$OUT/obj/$(basename "$src" .cpp).o"
  "$CXX_aarch64_linux_android" -std=c++20 -O2 -fPIC -ffunction-sections -fdata-sections \
    "${PM4_INC[@]}" -c "$src" -o "$obj"
  OBJS+=("$obj")
done
"$NDK_BIN/llvm-ar" rcs "$OUT/lib/libpm4_a740.a" "${OBJS[@]}"

echo "nativemetal: compiling nm-idroid-bridge for $T"
# rustc is a native Windows binary here and needs a Windows-style -L path.
case ${IDROID_HOST_OS:-$(uname -s)} in
  MINGW*|MSYS*|CYGWIN*|Windows_NT)
    LIB_DIR=$(cygpath -m "$OUT/lib") ;;
  *)
    LIB_DIR="$OUT/lib" ;;
esac
(
  cd "$NM"
  # pm4-a740 uses C++ exceptions; link libc++ statically so the APK needs no
  # extra libc++_shared.so and untrusted_app dlopen finds every RTTI symbol.
  export RUSTFLAGS="-L native=$LIB_DIR -l static=pm4_a740 -C link-arg=-lc++_static -C link-arg=-lc++abi -C link-arg=-lunwind"
  cargo build --release --target "$T" -p nm-idroid-bridge
)
cp "$NM/target/$T/release/libnm_idroid_bridge.so" "$OUT/lib/libnativemetal.so"
cp "$NM/rust/nm-idroid-bridge/include/nm_idroid_bridge.h" "$OUT/include/"
echo "nativemetal: built $OUT/lib/libnativemetal.so"
