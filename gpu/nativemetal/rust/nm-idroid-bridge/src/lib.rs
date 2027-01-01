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
}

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
                Box::into_raw(Box::new(NmIdroidDevice { backend, probe_json }))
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
