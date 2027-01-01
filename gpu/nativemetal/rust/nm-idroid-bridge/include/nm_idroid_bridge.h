/* SPDX-License-Identifier: GPL-3.0-or-later */
/* C ABI between iDroid's gpu-host and NativeMetal's KGSL backend. */
#ifndef NM_IDROID_BRIDGE_H
#define NM_IDROID_BRIDGE_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define NM_IDROID_BRIDGE_ABI_VERSION 1

typedef struct NmIdroidDevice NmIdroidDevice;

typedef struct NmIdroidSubmitResult {
    uint64_t fence_value;   /* KGSL context timestamp */
    uint32_t backend_kind;  /* NmBackendKind::LinuxMsm = 1 */
    uint32_t context_id;    /* KGSL draw context id */
    uint32_t segment_count; /* PM4 IB segments submitted */
    uint32_t reserved;
} NmIdroidSubmitResult;

/* Open /dev/kgsl-3d0, verify Adreno 740 chip id, create a draw context. */
NmIdroidDevice *nm_idroid_open(const char *kgsl_dev);
void nm_idroid_close(NmIdroidDevice *dev);

/* Static JSON with KGSL hardware parameters (chip id, gmem, VA range, context). */
const char *nm_idroid_probe_json(NmIdroidDevice *dev);

/* Last error string, valid until the next API call on this thread. */
const char *nm_idroid_take_error(void);

/* Import an iDroid surface-RAM dma-buf as a NativeMetal/KGSL resource.
 * Returns 0 on success; out_gpu_va and out_token_id receive the mapping. */
int nm_idroid_import_dmabuf(NmIdroidDevice *dev, int dmabuf_fd, uint64_t size_bytes,
                            uint32_t layout, uint32_t pixel_format, uint32_t width,
                            uint32_t height, uint32_t stride_bytes,
                            uint64_t *out_gpu_va, uint64_t *out_token_id);

/* Validate a serialized NmCommandBatch, emit A740 PM4 IBs, submit via KGSL. */
int nm_idroid_submit_batch(NmIdroidDevice *dev, const uint8_t *batch_bytes,
                           size_t batch_len, NmIdroidSubmitResult *out_result);

/* Submit already-emitted A740 PM4 dwords directly via KGSL. */
int nm_idroid_submit_pm4(NmIdroidDevice *dev, const uint32_t *words, uint32_t word_count,
                         NmIdroidSubmitResult *out_result);

/* Synchronous wait for a KGSL timestamp fence (false = timed out). */
int nm_idroid_wait_fence(NmIdroidDevice *dev, uint64_t fence_value, uint64_t timeout_ns);

/* Read the latest retired timestamp of this context. */
uint64_t nm_idroid_retired_timestamp(NmIdroidDevice *dev);

/* NativeAdrenoABI v2 user-client method dispatch (selectors 1..=21).
 * `in_bytes`/`out_bytes` are the raw IOKit struct-method payloads; returns an IOReturn. */
int32_t nm_idroid_abi_call(NmIdroidDevice *dev, uint32_t selector,
                           const uint8_t *in_bytes, size_t in_len,
                           uint8_t *out_bytes, size_t out_cap);

#ifdef __cplusplus
}
#endif

#endif /* NM_IDROID_BRIDGE_H */
