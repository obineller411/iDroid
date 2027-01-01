// SPDX-License-Identifier: GPL-3.0-or-later
//! C ABI bridge from iDroid's `gpu-host` to NativeMetal's Adreno 740 PM4 emitter
//! and the KGSL backend (`/dev/kgsl-3d0`).
//!
//! Pipeline:
//!   `NmCommandBatch` (guest `NativeAdrenoMetalV2` -> `metal-plan`) ->
//!   `nm_pm4_a740_emit_batch` (C++) -> `IdroidKgslBackend::submit_ibs` (Rust/KGSL)
//!
//! Every `extern "C"` entry point catches panics so nothing unwinds into C++.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::ffi::{c_char, c_int, CStr, CString};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr;

use backend_idroid_kgsl::{IdroidKgslBackend, IdroidKgslError};
use metal_plan::GpuBackendPrimitives;
use native_metal_schema::{BackendKind, ImageLayout, NmResourceToken};

thread_local! {
    static LAST_ERROR: RefCell<Option<CString>> = const { RefCell::new(None) };
}

fn set_error(msg: &str) {
    let c = CString::new(msg.replace('\0', " ")).unwrap_or_else(|_| c"error".to_owned());
    LAST_ERROR.with(|slot| *slot.borrow_mut() = Some(c));
}

fn ok() -> c_int {
    0
}

fn err(msg: &str) -> c_int {
    set_error(msg);
    -1
}

fn map_kgsl_err(e: &IdroidKgslError) -> c_int {
    let s = format!("{e:?}");
    err(&s)
}

#[repr(C)]
pub struct NmIdroidDevice {
    backend: IdroidKgslBackend,
    probe_json: CString,
    /// NativeAdrenoABI v2 handle (KGSL gpuobj id) -> (gpuobj_id, gpu_va, mmapsize).
    abi_bos: BTreeMap<u64, (u32, u64, u64)>,
    last_fence: u64,
}

const K_IORETURN_SUCCESS: c_int = 0;
const K_IORETURN_BAD_ARGUMENT: c_int = 0xe000_02c2u32 as c_int;
const K_IORETURN_UNSUPPORTED: c_int = 0xe000_02c7u32 as c_int;
const K_IORETURN_ABORTED: c_int = 0xe000_02ebu32 as c_int;

#[repr(C)]
#[derive(Debug, Default, Clone, Copy)]
pub struct NmIdroidSubmitResult {
    pub fence_value: u64,
    pub backend_kind: u32,
    pub context_id: u32,
    pub segment_count: u32,
    pub reserved: u32,
}

// Exact mirror of cpp/pm4-a740/include/pm4_a740/pm4_a740_cabi.h
#[repr(C)]
#[derive(Debug, Default, Clone, Copy)]
struct NmPm4EmitConfig {
    max_dwords_per_ib: u32,
    max_bo_refs_per_ib: u32,
    max_relocs_per_ib: u32,
    max_segments: u32,
    chip_id: u32,
    flags: u32,
    lrz_scratch_va: u64,
    lrz_scratch_bytes: u32,
    reserved_lrz: u32,
    lrz_tracker: *mut core::ffi::c_void,
    vsc_bo_va: u64,
    vsc_bo_bytes: u32,
    reserved_vsc: u32,
}

#[repr(C)]
#[derive(Debug, Default, Clone, Copy)]
struct NmPm4SegmentedResult {
    words: *mut u32,
    word_count: u32,
    segments: *mut NmIbSegmentDesc,
    segment_count: u32,
    bo_refs: *mut NmResourceToken,
    bo_ref_count: u32,
    relocs: *mut NmRelocEntry,
    reloc_count: u32,
    fences: *mut core::ffi::c_void,
    fence_count: u32,
    ib2_words: *mut u32,
    ib2_word_count: u32,
    ib2_patches: *mut core::ffi::c_void,
    ib2_patch_count: u32,
}

#[repr(C)]
#[derive(Debug, Default, Clone, Copy)]
struct NmIbSegmentDesc {
    ib_index: u32,
    word_offset: u32,
    word_count: u32,
    bo_ref_start: u32,
    bo_ref_count: u32,
    reloc_start: u32,
    reloc_count: u32,
    flags: u32,
}

#[repr(C)]
#[derive(Debug, Default, Clone, Copy)]
struct NmRelocEntry {
    command_index: u32,
    resource_index: u32,
    offset_in_resource: u64,
    expected_va: u64,
    access_flags: u32,
    reserved: u32,
}

const _: () = {
    assert!(size_of::<NmPm4EmitConfig>() == 64);
    assert!(size_of::<NmPm4SegmentedResult>() == 112);
    assert!(size_of::<NmIbSegmentDesc>() == 32);
    assert!(size_of::<NmRelocEntry>() == 32);
};

unsafe extern "C" {
    fn nm_pm4_a740_emit_batch(
        batch_bytes: *const u8,
        batch_len: usize,
        expected_as_generation: u64,
        config: *const NmPm4EmitConfig,
        out_result: *mut NmPm4SegmentedResult,
    ) -> i32;
    fn nm_pm4_a740_result_free(result: *mut NmPm4SegmentedResult);
    fn nm_pm4_a740_take_last_failure(
        site_out: *mut c_char,
        site_cap: usize,
        cmd_index_out: *mut u32,
        opcode_out: *mut u32,
    ) -> c_int;
}

/// Open `/dev/kgsl-3d0`, verify Adreno 740 and create a KGSL draw context.
#[unsafe(no_mangle)]
pub extern "C" fn nm_idroid_open(kgsl_dev: *const c_char) -> *mut NmIdroidDevice {
    let guard = catch_unwind(AssertUnwindSafe(|| {
        let path = if kgsl_dev.is_null() {
            backend_idroid_kgsl::kgsl::DEFAULT_KGSL_DEVICE
        } else {
            match unsafe { CStr::from_ptr(kgsl_dev) }.to_str() {
                Ok(s) => s,
                Err(_) => {
                    set_error("kgsl_dev is not valid UTF-8");
                    return ptr::null_mut();
                }
            }
        };
        match IdroidKgslBackend::open(path) {
            Ok(backend) => {
                let probe = backend.probe_json();
                let probe_json = CString::new(probe).unwrap_or_else(|_| c"{}".to_owned());
                Box::into_raw(Box::new(NmIdroidDevice {
                    backend,
                    probe_json,
                    abi_bos: BTreeMap::new(),
                    last_fence: 0,
                }))
            }
            Err(e) => {
                set_error(&format!("{e:?}"));
                ptr::null_mut()
            }
        }
    }));
    guard.unwrap_or_else(|_| {
        set_error("panic in nm_idroid_open");
        ptr::null_mut()
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nm_idroid_close(dev: *mut NmIdroidDevice) {
    if dev.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        drop(unsafe { Box::from_raw(dev) });
    }));
}

#[unsafe(no_mangle)]
pub extern "C" fn nm_idroid_probe_json(dev: *const NmIdroidDevice) -> *const c_char {
    if dev.is_null() {
        return ptr::null();
    }
    unsafe { (*dev).probe_json.as_ptr() }
}

thread_local! {
    /// Owns the string whose pointer `nm_idroid_take_error` last returned.
    static ERROR_OWNER: RefCell<Option<CString>> = const { RefCell::new(None) };
}

#[unsafe(no_mangle)]
pub extern "C" fn nm_idroid_take_error() -> *const c_char {
    let taken = LAST_ERROR.with(|slot| slot.borrow_mut().take());
    match taken {
        Some(c) => {
            let ptr = c.as_ptr();
            ERROR_OWNER.with(|owner| *owner.borrow_mut() = Some(c));
            ptr
        }
        None => c"".as_ptr(),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn nm_idroid_import_dmabuf(
    dev: *mut NmIdroidDevice,
    dmabuf_fd: c_int,
    size_bytes: u64,
    layout: u32,
    pixel_format: u32,
    width: u32,
    height: u32,
    stride_bytes: u32,
    out_gpu_va: *mut u64,
    out_token_id: *mut u64,
) -> c_int {
    if dev.is_null() || dmabuf_fd < 0 {
        return err("invalid arguments");
    }
    let guard = catch_unwind(AssertUnwindSafe(|| {
        match unsafe { &mut *dev }.backend.import_dmabuf(
            dmabuf_fd,
            size_bytes,
            layout as u16,
            pixel_format as u16,
            width,
            height,
            stride_bytes,
        ) {
            Ok(desc) => {
                if !out_gpu_va.is_null() {
                    unsafe { *out_gpu_va = desc.gpu_addr.va };
                }
                if !out_token_id.is_null() {
                    unsafe { *out_token_id = desc.token.id };
                }
                ok()
            }
            Err(e) => map_kgsl_err(&e),
        }
    }));
    guard.unwrap_or_else(|_| err("panic in nm_idroid_import_dmabuf"))
}

/// Emit A740 PM4 from a serialized `NmCommandBatch` and submit over KGSL.
#[unsafe(no_mangle)]
pub extern "C" fn nm_idroid_submit_batch(
    dev: *mut NmIdroidDevice,
    batch_bytes: *const u8,
    batch_len: usize,
    out_result: *mut NmIdroidSubmitResult,
) -> c_int {
    if dev.is_null() || batch_bytes.is_null() || batch_len == 0 {
        return err("invalid arguments");
    }
    let guard = catch_unwind(AssertUnwindSafe(|| {
        let d = unsafe { &mut *dev };
        let as_gen = d.backend.address_space_generation();
        let config = NmPm4EmitConfig {
            max_dwords_per_ib: 0x20000,
            max_bo_refs_per_ib: 1024,
            max_relocs_per_ib: 4096,
            max_segments: 128,
            chip_id: d.backend.hw_params().chip_id,
            ..Default::default()
        };
        let mut result = NmPm4SegmentedResult::default();
        let status = unsafe {
            nm_pm4_a740_emit_batch(
                batch_bytes,
                batch_len,
                as_gen,
                &config,
                &mut result,
            )
        };
        if status != 0 {
            let mut site = [0u8; 256];
            let mut ci = 0u32;
            let mut op = 0u32;
            unsafe {
                nm_pm4_a740_take_last_failure(
                    site.as_mut_ptr().cast(),
                    site.len(),
                    &mut ci,
                    &mut op,
                )
            };
            let site = CStr::from_bytes_until_nul(&site)
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            return err(&format!(
                "nm_pm4_a740_emit_batch status={status} site={site} cmd={ci} op={op}"
            ));
        }
        if result.reloc_count != 0 {
            unsafe { nm_pm4_a740_result_free(&mut result) };
            return err("KGSL fixed-VA backend requires zero unresolved PM4 relocs");
        }

        let segment_count = result.segment_count;
        let mut submit_result: Vec<Result<u64, IdroidKgslError>> = Vec::new();
        let mut bo_refs: Vec<NmResourceToken> = Vec::new();
        if !result.bo_refs.is_null() && result.bo_ref_count > 0 {
            bo_refs.extend_from_slice(unsafe {
                std::slice::from_raw_parts(result.bo_refs, result.bo_ref_count as usize)
            });
        }
        for s in 0..result.segment_count as usize {
            let seg = unsafe { *result.segments.add(s) };
            let words = unsafe {
                std::slice::from_raw_parts(
                    result.words.add(seg.word_offset as usize),
                    seg.word_count as usize,
                )
            };
            let refs = if seg.bo_ref_count > 0 {
                let start = seg.bo_ref_start as usize;
                let end = start + seg.bo_ref_count as usize;
                bo_refs.get(start..end).unwrap_or(&[]).to_vec()
            } else {
                bo_refs.clone()
            };
            // Submit each segment and keep the last fence; KGSL orders submissions by context.
            match d.backend.submit_ibs(&[words], &refs) {
                Ok(tok) => submit_result.push(Ok(tok.value)),
                Err(e) => {
                    submit_result.push(Err(e));
                    break;
                }
            }
        }
        unsafe { nm_pm4_a740_result_free(&mut result) };

        let fence = match submit_result.into_iter().last() {
            Some(Ok(v)) => v,
            Some(Err(e)) => return map_kgsl_err(&e),
            None => return err("PM4 emitter produced no segments"),
        };
        if !out_result.is_null() {
            unsafe {
                *out_result = NmIdroidSubmitResult {
                    fence_value: fence,
                    backend_kind: BackendKind::LinuxMsm as u32,
                    context_id: d.backend.context_id(),
                    segment_count,
                    reserved: 0,
                };
            }
        }
        ok()
    }));
    guard.unwrap_or_else(|_| err("panic in nm_idroid_submit_batch"))
}

#[unsafe(no_mangle)]
pub extern "C" fn nm_idroid_submit_pm4(
    dev: *mut NmIdroidDevice,
    words: *const u32,
    word_count: u32,
    out_result: *mut NmIdroidSubmitResult,
) -> c_int {
    if dev.is_null() || words.is_null() || word_count == 0 {
        return err("invalid arguments");
    }
    let guard = catch_unwind(AssertUnwindSafe(|| {
        let d = unsafe { &mut *dev };
        let slice = unsafe { std::slice::from_raw_parts(words, word_count as usize) };
        let refs: Vec<NmResourceToken> = Vec::new();
        match d.backend.submit_ibs(&[slice], &refs) {
            Ok(tok) => {
                if !out_result.is_null() {
                    unsafe {
                        *out_result = NmIdroidSubmitResult {
                            fence_value: tok.value,
                            backend_kind: BackendKind::LinuxMsm as u32,
                            context_id: d.backend.context_id(),
                            segment_count: 1,
                            reserved: 0,
                        };
                    }
                }
                ok()
            }
            Err(e) => map_kgsl_err(&e),
        }
    }));
    guard.unwrap_or_else(|_| err("panic in nm_idroid_submit_pm4"))
}

#[unsafe(no_mangle)]
pub extern "C" fn nm_idroid_wait_fence(
    dev: *mut NmIdroidDevice,
    fence_value: u64,
    timeout_ns: u64,
) -> c_int {
    if dev.is_null() {
        return err("invalid arguments");
    }
    let guard = catch_unwind(AssertUnwindSafe(|| {
        let d = unsafe { &mut *dev };
        let fence = native_metal_schema::NmFenceToken::new(
            BackendKind::LinuxMsm as u32,
            d.backend.context_id(),
            d.backend.address_space_generation(),
            fence_value,
        );
        match d.backend.wait(fence, timeout_ns) {
            Ok(true) => ok(),
            Ok(false) => err("fence wait timed out"),
            Err(e) => map_kgsl_err(&e),
        }
    }));
    guard.unwrap_or_else(|_| err("panic in nm_idroid_wait_fence"))
}

#[unsafe(no_mangle)]
pub extern "C" fn nm_idroid_retired_timestamp(dev: *const NmIdroidDevice) -> u64 {
    if dev.is_null() {
        return 0;
    }
    match unsafe { &*dev }.backend.read_retired_timestamp() {
        Ok(ts) => ts as u64,
        Err(_) => 0,
    }
}

// Keep ImageLayout imported for callers of import_dmabuf (layout validation lives in backend).
const _: u16 = ImageLayout::Ubwc4 as u16;

// ---------------------------------------------------------------------------
// NativeAdrenoABI v2 user-client methods (selectors 1..=21).
// The guest NativeAdrenoMetalV2 bundle calls these through iDroid's IOKit
// registry (`NativeAdreno` service, open type 0x4147); ikernel relays the raw
// scalar/struct payload to gpu-host, which calls this entry point.
// ---------------------------------------------------------------------------

#[inline]
fn rd_u32(b: &[u8], off: usize) -> Option<u32> {
    let s = b.get(off..off + 4)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}
#[inline]
fn rd_u64(b: &[u8], off: usize) -> Option<u64> {
    let s = b.get(off..off + 8)?;
    Some(u64::from_le_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]]))
}
#[inline]
fn wr_u32(b: &mut [u8], off: usize, v: u32) -> bool {
    if let Some(s) = b.get_mut(off..off + 4) {
        s.copy_from_slice(&v.to_le_bytes());
        true
    } else {
        false
    }
}
#[inline]
fn wr_u64(b: &mut [u8], off: usize, v: u64) -> bool {
    if let Some(s) = b.get_mut(off..off + 8) {
        s.copy_from_slice(&v.to_le_bytes());
        true
    } else {
        false
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn nm_idroid_abi_call(
    dev: *mut NmIdroidDevice,
    selector: u32,
    in_bytes: *const u8,
    in_len: usize,
    out_bytes: *mut u8,
    out_cap: usize,
) -> c_int {
    if dev.is_null() {
        return K_IORETURN_ABORTED;
    }
    let guard = catch_unwind(AssertUnwindSafe(|| {
        let d = unsafe { &mut *dev };
        let inp: &[u8] = if in_bytes.is_null() || in_len == 0 {
            &[]
        } else {
            unsafe { core::slice::from_raw_parts(in_bytes, in_len) }
        };
        let out: &mut [u8] = if out_bytes.is_null() || out_cap == 0 {
            &mut []
        } else {
            unsafe { core::slice::from_raw_parts_mut(out_bytes, out_cap) }
        };

        match selector {
            // QUERY: NativeAdrenoAbiParams (24 bytes)
            1 => {
                if out.len() < 24 {
                    return K_IORETURN_BAD_ARGUMENT;
                }
                wr_u32(out, 0, 2); // abi_version
                wr_u32(out, 4, 64); // input_bits
                wr_u32(out, 8, 64); // output_bits
                // CLIENT_IOVA | CACHED_COHERENT | SUBMIT_MANIFEST_FLEX | IMPORT_RW_COHERENT
                wr_u32(out, 12, 1 | 2 | 64 | 128);
                wr_u64(out, 16, 256 << 20); // max_bo_bytes
                K_IORETURN_SUCCESS
            }
            // BO_ALLOC: in {bytes:u64, align_log2:u32, contiguous:u32}, out {handle:u64}
            2 => {
                if inp.len() < 16 || out.len() < 8 {
                    return K_IORETURN_BAD_ARGUMENT;
                }
                let bytes = match rd_u64(inp, 0) {
                    Some(v) if v > 0 && v <= (256u64 << 20) => v,
                    _ => return K_IORETURN_BAD_ARGUMENT,
                };
                match d.backend.abi_alloc_bo(bytes) {
                    Ok((id, iova, mmapsize)) => {
                        let handle = u64::from(id);
                        d.abi_bos.insert(handle, (id, iova, mmapsize));
                        wr_u64(out, 0, handle);
                        K_IORETURN_SUCCESS
                    }
                    Err(e) => {
                        set_error(&format!("ABI BO_ALLOC: {e:?}"));
                        K_IORETURN_ABORTED
                    }
                }
            }
            // BO_MAP: in NativeAdrenoAbiBoMap (32B), out NativeAdrenoAbiBoMapReply (8B)
            3 => {
                if inp.len() < 32 || out.len() < 8 {
                    return K_IORETURN_BAD_ARGUMENT;
                }
                let handle = rd_u64(inp, 0).unwrap_or(0);
                match d.abi_bos.get(&handle) {
                    Some(&(_, iova, _)) => {
                        wr_u64(out, 0, iova);
                        K_IORETURN_SUCCESS
                    }
                    None => K_IORETURN_BAD_ARGUMENT,
                }
            }
            // BO_FREE: in NativeAdrenoAbiBoFree (8B)
            4 => {
                if inp.len() < 8 {
                    return K_IORETURN_BAD_ARGUMENT;
                }
                let handle = rd_u64(inp, 0).unwrap_or(0);
                if let Some((id, _, _)) = d.abi_bos.remove(&handle) {
                    let _ = d.backend.abi_free_bo(id);
                }
                K_IORETURN_SUCCESS
            }
            // SUBMIT / SUBMIT_MANIFEST / SUBMIT_MANIFEST_FLEX
            5 | 19 | 21 => {
                let (n_ib, buf_off, wait_fence, access_off, n_acc) = match selector {
                    5 | 19 => {
                        if inp.len() < 40 {
                            return K_IORETURN_BAD_ARGUMENT;
                        }
                        // NativeAdrenoAbiSubmit header: buffer_count@0, queue@8,
                        // wait_fence@16, buffers@32 (24B each).
                        let n = rd_u32(inp, 0).unwrap_or(0) as usize;
                        let wf = rd_u64(inp, 16).unwrap_or(0);
                        if n > 128 || inp.len() < 32 + n * 24 {
                            return K_IORETURN_BAD_ARGUMENT;
                        }
                        let acc = if selector == 19 {
                            // manifest_flags@3104, access_count@3108, accesses@3120 (24B)
                            if inp.len() < 3112 {
                                return K_IORETURN_BAD_ARGUMENT;
                            }
                            let a = rd_u32(inp, 3108).unwrap_or(0) as usize;
                            if a > 40 || inp.len() < 3120 + a * 24 {
                                return K_IORETURN_BAD_ARGUMENT;
                            }
                            (Some(3120), a)
                        } else {
                            (None, 0)
                        };
                        (n, 32, wf, acc.0, acc.1)
                    }
                    _ => {
                        // Method 21 header (48B): buffer_count@0, access_count@4,
                        // wait_fence@16, buffers@48, accesses@48 + n_ib*24.
                        if inp.len() < 48 {
                            return K_IORETURN_BAD_ARGUMENT;
                        }
                        let n = rd_u32(inp, 0).unwrap_or(0) as usize;
                        let a = rd_u32(inp, 4).unwrap_or(0) as usize;
                        let wf = rd_u64(inp, 16).unwrap_or(0);
                        if n == 0 || n > 32 || a > 160 || inp.len() < 48 + (n + a) * 24 {
                            return K_IORETURN_BAD_ARGUMENT;
                        }
                        (n, 48, wf, Some(48 + n * 24), a)
                    }
                };
                if wait_fence > 0 && wait_fence > d.last_fence {
                    // Out-of-order fence: wait for it before submitting.
                    let tok = native_metal_schema::NmFenceToken::new(
                        BackendKind::LinuxMsm as u32,
                        d.backend.context_id(),
                        d.backend.address_space_generation(),
                        wait_fence,
                    );
                    let _ = d.backend.wait(tok, 5_000_000_000);
                }
                let mut ibs: Vec<(u32, u64, u64)> = Vec::with_capacity(n_ib);
                for i in 0..n_ib {
                    let off = buf_off + i * 24;
                    let handle = rd_u64(inp, off).unwrap_or(0);
                    let iova = rd_u64(inp, off + 8).unwrap_or(0);
                    let bytes = rd_u64(inp, off + 16).unwrap_or(0);
                    if let Some(&(id, _, _)) = d.abi_bos.get(&handle) {
                        if iova != 0 && bytes != 0 {
                            ibs.push((id, iova, bytes));
                        }
                    }
                }
                let mut objlist: Vec<(u32, u64, u64)> = Vec::new();
                if let Some(aoff) = access_off {
                    for i in 0..n_acc {
                        let off = aoff + i * 24;
                        let handle = rd_u64(inp, off).unwrap_or(0);
                        if let Some(&(id, iova, size)) = d.abi_bos.get(&handle) {
                            objlist.push((id, iova, size));
                        }
                    }
                }
                match d.backend.abi_submit_ibs(&ibs, &objlist) {
                    Ok(fence) => {
                        d.last_fence = fence;
                        if out.len() >= 8 {
                            wr_u64(out, 0, fence);
                        }
                        K_IORETURN_SUCCESS
                    }
                    Err(e) => {
                        set_error(&format!("ABI SUBMIT: {e:?}"));
                        K_IORETURN_ABORTED
                    }
                }
            }
            // WAIT_FENCE: in {fence:u64, timeout_ns:u64}
            6 => {
                if inp.len() < 16 {
                    return K_IORETURN_BAD_ARGUMENT;
                }
                let fence = rd_u64(inp, 0).unwrap_or(0);
                let timeout = rd_u64(inp, 8).unwrap_or(0);
                let tok = native_metal_schema::NmFenceToken::new(
                    BackendKind::LinuxMsm as u32,
                    d.backend.context_id(),
                    d.backend.address_space_generation(),
                    fence,
                );
                match d.backend.wait(tok, timeout) {
                    Ok(true) | Ok(false) => K_IORETURN_SUCCESS,
                    Err(e) => {
                        set_error(&format!("ABI WAIT_FENCE: {e:?}"));
                        K_IORETURN_ABORTED
                    }
                }
            }
            // GET_TIMESTAMP: out NativeAdrenoAbiTimestamp (8B)
            7 => {
                if out.len() < 8 {
                    return K_IORETURN_BAD_ARGUMENT;
                }
                wr_u64(out, 0, d.last_fence);
                K_IORETURN_SUCCESS
            }
            // GET_STATUS: out NativeAdrenoAbiStatus (16B)
            8 => {
                if out.len() < 16 {
                    return K_IORETURN_BAD_ARGUMENT;
                }
                wr_u64(out, 0, 0);
                wr_u64(out, 8, 0);
                K_IORETURN_SUCCESS
            }
            // SET_METADATA / GET_METADATA
            9 => K_IORETURN_SUCCESS,
            10 => K_IORETURN_SUCCESS,
            // CREATE_QUEUE / CLOSE_QUEUE
            11 | 12 => {
                if out.len() >= 8 {
                    wr_u64(out, 0, 1);
                }
                K_IORETURN_SUCCESS
            }
            // BO_CPU_MAP: in {handle:u64}, out {token:u32, reserved:u32, bytes:u64}
            13 => {
                if inp.len() < 8 || out.len() < 16 {
                    return K_IORETURN_BAD_ARGUMENT;
                }
                let handle = rd_u64(inp, 0).unwrap_or(0);
                match d.abi_bos.get(&handle) {
                    Some(&(id, _, size)) => {
                        wr_u32(out, 0, id);
                        wr_u32(out, 4, 0);
                        wr_u64(out, 8, size);
                        K_IORETURN_SUCCESS
                    }
                    None => K_IORETURN_BAD_ARGUMENT,
                }
            }
            // BO_CPU_UNMAP
            14 => K_IORETURN_SUCCESS,
            // GET_DEVICE_INFO: out NativeAdrenoAbiDeviceInfo (64B)
            15 => {
                if out.len() < 64 {
                    return K_IORETURN_BAD_ARGUMENT;
                }
                let hw = d.backend.hw_params();
                out[..64].fill(0);
                wr_u32(out, 0, hw.chip_id);
                wr_u32(out, 4, hw.gmem_bytes.min(u32::MAX as u64) as u32);
                wr_u64(out, 8, hw.gmem_base);
                wr_u64(out, 16, 0); // uche_trap_base
                wr_u64(out, 24, hw.va_start);
                wr_u64(out, 32, hw.va_size);
                wr_u32(out, 40, hw.highest_bank_bit);
                wr_u32(out, 44, 4); // ubwc_swizzle
                wr_u32(out, 48, 0); // macrotile_mode
                wr_u32(out, 52, 4); // ubwc_version
                wr_u32(out, 56, 1 | 2); // DEVICE_FLAGS_CLIENT_IOVA | CACHED_COHERENT
                K_IORETURN_SUCCESS
            }
            // BO_IMPORT: host-imported IOSurface pages are not exposed by ikernel's
            // NativeAdrenoABI bridge; the guest falls back to copying into owned BOs.
            16 => K_IORETURN_UNSUPPORTED,
            // SET_PRIORITY / NOTE
            17 | 18 => K_IORETURN_SUCCESS,
            // GET_SURFACE_GEN
            20 => {
                if out.len() < 8 {
                    return K_IORETURN_BAD_ARGUMENT;
                }
                wr_u64(out, 0, 1);
                K_IORETURN_SUCCESS
            }
            _ => K_IORETURN_UNSUPPORTED,
        }
    }));
    guard.unwrap_or_else(|_| {
        set_error("panic in nm_idroid_abi_call");
        K_IORETURN_ABORTED
    })
}

