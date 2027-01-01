// SPDX-License-Identifier: GPL-3.0-or-later
#pragma once

// Optional NativeMetal backend for gpu-host: loads libnativemetal.so (built by
// scripts/build-nativemetal.sh), which links NativeMetal's A740 PM4 emitter and
// the iDroid KGSL backend (/dev/kgsl-3d0). Loaded only with --nativemetal so the
// default reims-vgpu/metal2vulkan/Turnip path is untouched.

#include <dlfcn.h>
#include <stdint.h>
#include <stdio.h>

#include <string>

namespace nativemetal {

struct SubmitResult {
  uint64_t fence_value;
  uint32_t backend_kind;
  uint32_t context_id;
  uint32_t segment_count;
  uint32_t reserved;
};

using OpenFn = void* (*)(const char*);
using CloseFn = void (*)(void*);
using ProbeFn = const char* (*)(const void*);
using ErrorFn = const char* (*)(void);
using ImportFn = int (*)(void*, int, uint64_t, uint32_t, uint32_t, uint32_t, uint32_t,
                         uint32_t, uint64_t*, uint64_t*);
using SubmitBatchFn = int (*)(void*, const uint8_t*, size_t, SubmitResult*);
using SubmitPm4Fn = int (*)(void*, const uint32_t*, uint32_t, SubmitResult*);
using WaitFn = int (*)(void*, uint64_t, uint64_t);
using RetiredFn = uint64_t (*)(const void*);
using AbiCallFn = int32_t (*)(void*, uint32_t, const uint8_t*, size_t, uint8_t*, size_t);

struct Api {
  void* lib = nullptr;
  void* device = nullptr;
  OpenFn open = nullptr;
  CloseFn close = nullptr;
  ProbeFn probe = nullptr;
  ErrorFn take_error = nullptr;
  ImportFn import_dmabuf = nullptr;
  SubmitBatchFn submit_batch = nullptr;
  SubmitPm4Fn submit_pm4 = nullptr;
  WaitFn wait_fence = nullptr;
  RetiredFn retired_timestamp = nullptr;
  AbiCallFn abi_call = nullptr;

  template <typename T> bool load(T& fn, const char* name) {
    fn = reinterpret_cast<T>(dlsym(lib, name));
    if (!fn) {
      fprintf(stderr, "gpu-host: libnativemetal.so missing %s: %s\n", name, dlerror());
      return false;
    }
    return true;
  }

  bool start(const char* dir, const char* kgsl_dev = nullptr) {
    std::string path = dir ? std::string(dir) + "/libnativemetal.so" : "libnativemetal.so";
    lib = dlopen(path.c_str(), RTLD_NOW | RTLD_LOCAL);
    if (!lib) {
      fprintf(stderr, "gpu-host: cannot load %s: %s\n", path.c_str(), dlerror());
      return false;
    }
    if (!load(open, "nm_idroid_open") || !load(close, "nm_idroid_close") ||
        !load(probe, "nm_idroid_probe_json") || !load(take_error, "nm_idroid_take_error") ||
        !load(import_dmabuf, "nm_idroid_import_dmabuf") ||
        !load(submit_batch, "nm_idroid_submit_batch") ||
        !load(submit_pm4, "nm_idroid_submit_pm4") ||
        !load(wait_fence, "nm_idroid_wait_fence") ||
        !load(retired_timestamp, "nm_idroid_retired_timestamp") ||
        !load(abi_call, "nm_idroid_abi_call")) {
      stop();
      return false;
    }
    device = open(kgsl_dev);
    if (!device) {
      fprintf(stderr, "gpu-host: nm_idroid_open failed: %s\n", take_error());
      stop();
      return false;
    }
    fprintf(stderr, "gpu-host: NativeMetal KGSL backend ready: %s\n", probe(device));
    return true;
  }

  const char* error() const { return take_error ? take_error() : "no error"; }

  void stop() {
    if (device && close) close(device);
    device = nullptr;
    if (lib) dlclose(lib);
    lib = nullptr;
  }

  ~Api() { stop(); }
};

inline Api& instance() {
  static Api api;
  return api;
}

}  // namespace nativemetal
