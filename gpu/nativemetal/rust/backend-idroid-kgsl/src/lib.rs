// SPDX-License-Identifier: GPL-3.0-or-later
//! NativeMetal backend for iDroid on Qualcomm KGSL (`/dev/kgsl-3d0`).
//!
//! iDroid's `dev.idroid.panel` runs as `u:r:untrusted_app`; SELinux denies
//! `/dev/dri/renderD128` (`graphics_device`) but permits `/dev/kgsl-3d0`
//! (`gpu_device`, already used by Turnip). This backend implements all six
//! `GpuBackendPrimitives` operations directly on KGSL ioctls, with zero
//! Vulkan/Turnip/DRM dependency, and adds dma-buf import for iDroid's
//! in-place `surface RAM` IOSurfaces.
//!
//! `backend_kind()` reports `BackendKind::LinuxMsm` because KGSL is the kernel
//! client of the same `msm` DRM/Adreno hardware; the `probe_json()` string
//! identifies the KGSL transport distinctly for diagnostics.

pub mod kgsl;

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::sync::atomic::{fence, Ordering};

use metal_plan::{GpuBackendPrimitives, ResourceAllocRequest};
use native_metal_schema::{
    visibility_flags, BackendKind, CoherencyMode, ImageLayout, NmFenceToken, NmGpuAddress,
    NmResourceDescriptor, NmResourceToken, NmVisibilityContract, PixelFormat, ResourceKind,
    ADRENO740_CHIP_ID, ADRENO740_PAGE_BYTES,
};

use crate::kgsl::*;

#[derive(Debug)]
pub enum IdroidKgslError {
    Io(io::Error),
    UnsupportedPlatform,
    InvalidArgument(&'static str),
    UnexpectedChipId { expected: u32, got: u32 },
    UnknownBo(NmResourceToken),
    StaleGeneration { expected: u64, got: u64 },
    GpuFault { faults_after: u32 },
    GpuHang { fence: NmFenceToken },
}

impl From<io::Error> for IdroidKgslError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct KgslHwParams {
    pub device_id: u32,
    pub chip_id: u32,
    pub gpu_id: u32,
    pub mmu_enabled: u32,
    pub gmem_base: u64,
    pub gmem_bytes: u64,
    pub va_start: u64,
    pub va_size: u64,
    pub highest_bank_bit: u32,
    pub ubwc_mode: u32,
}

#[derive(Debug, Clone, Copy)]
struct KgslBo {
    token: NmResourceToken,
    gpuobj_id: u32,
    iova: u64,
    size_bytes: u64,
    mmapsize: u64,
    mmap_ptr: Option<*mut u8>,
    /// Non-None for dma-buf imports whose dup'd fd we own and must close on free.
    owned_fd: Option<RawFd>,
    descriptor: NmResourceDescriptor,
}

#[derive(Debug, Clone, Copy)]
struct PendingIbBo {
    fence: NmFenceToken,
    gpuobj_id: u32,
    mmap_ptr: Option<*mut u8>,
    size_bytes: u64,
    mmapsize: u64,
}

pub struct IdroidKgslBackend {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    fd: OwnedFd,
    hw: KgslHwParams,
    context_id: u32,
    address_space_generation: u64,
    next_token_id: u64,
    bos: BTreeMap<u64, KgslBo>,
    pending_ibs: std::collections::VecDeque<PendingIbBo>,
    last_timestamp: u32,
}

impl IdroidKgslBackend {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    pub fn open(dev_path: &str) -> Result<Self, IdroidKgslError> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(dev_path)?;
        let fd = OwnedFd::from(file);
        Self::from_fd(fd)
    }

    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    pub fn open(_dev_path: &str) -> Result<Self, IdroidKgslError> {
        Err(IdroidKgslError::UnsupportedPlatform)
    }

    #[cfg(any(target_os = "linux", target_os = "android"))]
    fn from_fd(fd: OwnedFd) -> Result<Self, IdroidKgslError> {
        let raw = fd.as_raw_fd();
        let mut info = KgslDeviceInfo::default();
        let mut gp = KgslDeviceGetProperty {
            ptype: KGSL_PROP_DEVICE_INFO,
            value: (&mut info as *mut KgslDeviceInfo).cast(),
            sizebytes: size_of::<KgslDeviceInfo>(),
        };
        unsafe { raw::ioctl_ptr(raw, IOCTL_KGSL_DEVICE_GETPROPERTY, &mut gp) }?;
        if info.chip_id != ADRENO740_CHIP_ID && info.chip_id != 0x43051401 {
            return Err(IdroidKgslError::UnexpectedChipId {
                expected: ADRENO740_CHIP_ID,
                got: info.chip_id,
            });
        }

        let mut hw = KgslHwParams {
            device_id: info.device_id,
            chip_id: info.chip_id,
            gpu_id: info.gpu_id,
            mmu_enabled: info.mmu_enabled,
            gmem_base: info.gmem_gpubaseaddr as u64,
            gmem_bytes: info.gmem_sizebytes as u64,
            ..Default::default()
        };

        let mut bank: u32 = 0;
        let mut gp = KgslDeviceGetProperty {
            ptype: KGSL_PROP_HIGHEST_BANK_BIT,
            value: (&mut bank as *mut u32).cast(),
            sizebytes: size_of::<u32>(),
        };
        if unsafe { raw::ioctl_ptr(raw, IOCTL_KGSL_DEVICE_GETPROPERTY, &mut gp) }.is_ok() {
            hw.highest_bank_bit = bank;
        }

        let mut ubwc: u32 = 0;
        let mut gp = KgslDeviceGetProperty {
            ptype: KGSL_PROP_UBWC_MODE,
            value: (&mut ubwc as *mut u32).cast(),
            sizebytes: size_of::<u32>(),
        };
        if unsafe { raw::ioctl_ptr(raw, IOCTL_KGSL_DEVICE_GETPROPERTY, &mut gp) }.is_ok() {
            hw.ubwc_mode = ubwc;
        }

        let mut sp = KgslSpGenericMem::default();
        let mut gp = KgslDeviceGetProperty {
            ptype: KGSL_PROP_SP_GENERIC_MEM,
            value: (&mut sp as *mut KgslSpGenericMem).cast(),
            sizebytes: size_of::<KgslSpGenericMem>(),
        };
        if unsafe { raw::ioctl_ptr(raw, IOCTL_KGSL_DEVICE_GETPROPERTY, &mut gp) }.is_ok() {
            hw.va_start = sp.local;
            hw.va_size = sp.pvt;
        }

        // adreno_drawctxt_create rejects legacy context switching unless both
        // PREAMBLE and NO_GMEM_ALLOC are set (verified on the device).
        let mut ctxt = KgslDrawctxtCreate {
            flags: KGSL_CONTEXT_PREAMBLE
                | KGSL_CONTEXT_NO_GMEM_ALLOC
                | KGSL_CONTEXT_PER_CONTEXT_TS
                | ((KGSL_CONTEXT_TYPE_VK << KGSL_CONTEXT_TYPE_SHIFT) & KGSL_CONTEXT_TYPE_MASK),
            drawctxt_id: KGSL_CONTEXT_INVALID,
        };
        unsafe { raw::ioctl_ptr(raw, IOCTL_KGSL_DRAWCTXT_CREATE, &mut ctxt) }?;

        Ok(Self {
            fd,
            hw,
            context_id: ctxt.drawctxt_id,
            address_space_generation: 1,
            next_token_id: 1,
            bos: BTreeMap::new(),
            pending_ibs: std::collections::VecDeque::new(),
            last_timestamp: 0,
        })
    }

    pub fn hw_params(&self) -> KgslHwParams {
        self.hw
    }

    pub fn context_id(&self) -> u32 {
        self.context_id
    }

    pub fn probe_json(&self) -> String {
        format!(
            "{{\"transport\":\"kgsl\",\"device\":\"{}\",\"chip_id\":\"0x{:08x}\",\
             \"gpu_id\":{},\"gmem_base\":\"0x{:x}\",\"gmem_bytes\":{},\
             \"highest_bank_bit\":{},\"ubwc_mode\":{},\"va_start\":\"0x{:x}\",\
             \"va_size\":\"0x{:x}\",\"context_id\":{},\"as_generation\":{}}}",
            DEFAULT_KGSL_DEVICE,
            self.hw.chip_id,
            self.hw.gpu_id,
            self.hw.gmem_base,
            self.hw.gmem_bytes,
            self.hw.highest_bank_bit,
            self.hw.ubwc_mode,
            self.hw.va_start,
            self.hw.va_size,
            self.context_id,
            self.address_space_generation,
        )
    }

    #[cfg(any(target_os = "linux", target_os = "android"))]
    fn alloc_raw_gpuobj(
        &self,
        size_bytes: u64,
        flags: u64,
    ) -> Result<(u32, u64, u64, *mut u8), IdroidKgslError> {
        let raw = self.fd.as_raw_fd();
        let mut alloc = KgslGpuobjAlloc {
            size: size_bytes,
            flags,
            va_len: 0,
            ..Default::default()
        };
        unsafe { raw::ioctl_ptr(raw, IOCTL_KGSL_GPUOBJ_ALLOC, &mut alloc) }?;
        let mut info = KgslGpuobjInfo {
            id: alloc.id,
            ..Default::default()
        };
        unsafe { raw::ioctl_ptr(raw, IOCTL_KGSL_GPUOBJ_INFO, &mut info) }?;
        let ptr = unsafe { raw::mmap_gpuobj(raw, alloc.id, alloc.mmapsize as usize) }?;
        Ok((alloc.id, info.gpuaddr, alloc.mmapsize, ptr))
    }

    #[cfg(any(target_os = "linux", target_os = "android"))]
    fn free_raw_gpuobj(
        &self,
        gpuobj_id: u32,
        mmap_ptr: Option<*mut u8>,
        mmapsize: u64,
    ) -> Result<(), IdroidKgslError> {
        if let Some(ptr) = mmap_ptr {
            let _ = unsafe { raw::munmap_gpuobj(ptr, mmapsize as usize) };
        }
        let mut free = KgslGpuobjFree {
            id: gpuobj_id,
            ..Default::default()
        };
        unsafe { raw::ioctl_ptr(self.fd.as_raw_fd(), IOCTL_KGSL_GPUOBJ_FREE, &mut free) }?;
        Ok(())
    }

    /// Import an external dma-buf (iDroid's surface RAM / IOSurface backing)
    /// as a KGSL GPU object, returning a NativeMetal resource descriptor.
    ///
    /// `fd` is duplicated internally; the caller keeps ownership of its fd.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    pub fn import_dmabuf(
        &mut self,
        fd: RawFd,
        size_bytes: u64,
        layout: u16,
        pixel_format: u16,
        width: u32,
        height: u32,
        stride_bytes: u32,
    ) -> Result<NmResourceDescriptor, IdroidKgslError> {
        let raw = self.fd.as_raw_fd();
        let dup = unsafe { libc_dup::dup(fd)? };
        let mut import_priv = KgslGpuobjImportDmaBuf { fd: dup.as_raw_fd() };
        // Do NOT set KGSL_MEMFLAGS_USE_CPU_MAP: with CPU-map enabled KGSL
        // reports gpuaddr=0 (SVM host pointer), which IOCTL_KGSL_GPU_COMMAND
        // rejects with EINVAL. Verified on the device.
        let flags = kgsl_cachemode(KGSL_CACHEMODE_UNCACHED) | kgsl_memalign(12);
        let mut imp = KgslGpuobjImport {
            priv_data: (&mut import_priv as *mut KgslGpuobjImportDmaBuf) as u64,
            priv_len: size_of::<KgslGpuobjImportDmaBuf>() as u64,
            flags,
            import_type: KGSL_USER_MEM_TYPE_DMABUF,
            id: 0,
        };
        unsafe { raw::ioctl_ptr(raw, IOCTL_KGSL_GPUOBJ_IMPORT, &mut imp) }?;
        let mut info = KgslGpuobjInfo {
            id: imp.id,
            ..Default::default()
        };
        unsafe { raw::ioctl_ptr(raw, IOCTL_KGSL_GPUOBJ_INFO, &mut info) }?;
        let mmapsize = info.size.max(size_bytes);
        let ptr = unsafe { raw::mmap_gpuobj(raw, imp.id, mmapsize as usize)? };

        let id = self.next_token_id;
        self.next_token_id += 1;
        let token = NmResourceToken {
            id,
            generation: self.address_space_generation as u32,
            kind: ResourceKind::ExternalDmaBuf as u16,
            flags: 0,
        };
        let vis = NmVisibilityContract {
            coherency_mode: CoherencyMode::HostImportExplicitMaint as u32,
            cpu_access_mask: 3,
            gpu_access_mask: 3,
            capability_flags: visibility_flags::EXTERNAL_SHARED
                | visibility_flags::REQUIRES_CPU_CLEAN_BEFORE_GPU
                | visibility_flags::REQUIRES_CPU_INVALIDATE_AFTER_GPU,
        };
        let desc = NmResourceDescriptor {
            token,
            gpu_addr: NmGpuAddress {
                va: info.gpuaddr,
                address_space_generation: self.address_space_generation,
                size_bytes: mmapsize,
                align_bytes: ADRENO740_PAGE_BYTES,
                flags: 0,
            },
            visibility: vis,
            layout,
            pixel_format,
            width,
            height,
            stride_bytes,
        };
        self.bos.insert(
            id,
            KgslBo {
                token,
                gpuobj_id: imp.id,
                iova: info.gpuaddr,
                size_bytes: mmapsize,
                mmapsize,
                mmap_ptr: Some(ptr),
                owned_fd: {
                    let raw_fd = dup.as_raw_fd();
                    core::mem::forget(dup);
                    Some(raw_fd)
                },
                descriptor: desc,
            },
        );
        Ok(desc)
    }

    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    pub fn import_dmabuf(
        &mut self,
        _fd: RawFd,
        _size_bytes: u64,
        _layout: u16,
        _pixel_format: u16,
        _width: u32,
        _height: u32,
        _stride_bytes: u32,
    ) -> Result<NmResourceDescriptor, IdroidKgslError> {
        Err(IdroidKgslError::UnsupportedPlatform)
    }

    pub fn write_bo(
        &mut self,
        token: NmResourceToken,
        offset: u64,
        data: &[u8],
    ) -> Result<(), IdroidKgslError> {
        let bo = *self.bos.get(&token.id).ok_or(IdroidKgslError::UnknownBo(token))?;
        if bo.token != token {
            return Err(IdroidKgslError::UnknownBo(token));
        }
        let end = offset
            .checked_add(data.len() as u64)
            .ok_or(IdroidKgslError::InvalidArgument("write_bo offset overflow"))?;
        if end > bo.size_bytes {
            return Err(IdroidKgslError::InvalidArgument("write_bo out of bounds"));
        }
        let ptr = bo.mmap_ptr.ok_or(IdroidKgslError::InvalidArgument("bo not mapped"))?;
        self.make_cpu_visible(token)?;
        unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), ptr.add(offset as usize), data.len()) };
        self.make_gpu_visible(token)?;
        Ok(())
    }

    pub fn read_bo(
        &mut self,
        token: NmResourceToken,
        offset: u64,
        len: usize,
    ) -> Result<Vec<u8>, IdroidKgslError> {
        let bo = *self.bos.get(&token.id).ok_or(IdroidKgslError::UnknownBo(token))?;
        if bo.token != token {
            return Err(IdroidKgslError::UnknownBo(token));
        }
        let end = offset
            .checked_add(len as u64)
            .ok_or(IdroidKgslError::InvalidArgument("read_bo offset overflow"))?;
        if end > bo.size_bytes {
            return Err(IdroidKgslError::InvalidArgument("read_bo out of bounds"));
        }
        let ptr = bo.mmap_ptr.ok_or(IdroidKgslError::InvalidArgument("bo not mapped"))?;
        self.make_cpu_visible(token)?;
        let mut out = vec![0u8; len];
        unsafe { core::ptr::copy_nonoverlapping(ptr.add(offset as usize), out.as_mut_ptr(), len) };
        Ok(out)
    }

    pub fn free_bo(&mut self, token: NmResourceToken) -> Result<(), IdroidKgslError> {
        let bo = self.bos.remove(&token.id).ok_or(IdroidKgslError::UnknownBo(token))?;
        if bo.token != token {
            return Err(IdroidKgslError::UnknownBo(token));
        }
        #[cfg(any(target_os = "linux", target_os = "android"))]
        {
            self.free_raw_gpuobj(bo.gpuobj_id, bo.mmap_ptr, bo.mmapsize)?;
            if let Some(fd) = bo.owned_fd {
                unsafe { libc_dup::close(fd) };
            }
        }
        Ok(())
    }

    /// Submit A740 PM4 indirect buffers through `IOCTL_KGSL_GPU_COMMAND`.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    pub fn submit_ibs(
        &mut self,
        ibs: &[&[u32]],
        bo_refs: &[NmResourceToken],
    ) -> Result<NmFenceToken, IdroidKgslError> {
        if ibs.is_empty() || ibs.len() > 128 {
            return Err(IdroidKgslError::InvalidArgument("ib_count out of range 1..=128"));
        }
        let raw = self.fd.as_raw_fd();
        let mut cmds: Vec<KgslCommandObject> = Vec::with_capacity(ibs.len());
        let mut objs: Vec<KgslCommandObject> = Vec::with_capacity(bo_refs.len());
        let mut temp_ib_bos: Vec<(u32, *mut u8, u64)> = Vec::with_capacity(ibs.len());

        let mut seen: BTreeMap<u64, usize> = BTreeMap::new();
        for &tok in bo_refs {
            let bo = *self.bos.get(&tok.id).ok_or(IdroidKgslError::UnknownBo(tok))?;
            if bo.token != tok {
                return Err(IdroidKgslError::UnknownBo(tok));
            }
            if let Some(&idx) = seen.get(&bo.iova) {
                objs[idx].size = objs[idx].size.max(bo.size_bytes);
            } else {
                seen.insert(bo.iova, objs.len());
                objs.push(KgslCommandObject {
                    offset: 0,
                    gpuaddr: bo.iova,
                    size: bo.size_bytes,
                    flags: KGSL_OBJLIST_MEMOBJ,
                    id: bo.gpuobj_id,
                });
            }
        }

        for words in ibs {
            if words.is_empty() {
                continue;
            }
            let byte_len = (words.len() * 4) as u64;
            let aligned = ((byte_len + ADRENO740_PAGE_BYTES as u64 - 1)
                / ADRENO740_PAGE_BYTES as u64)
                * ADRENO740_PAGE_BYTES as u64;
            let flags = kgsl_cachemode(KGSL_CACHEMODE_UNCACHED)
                | kgsl_memtype(KGSL_MEMTYPE_COMMAND)
                | kgsl_memalign(12);
            let (id, iova, mmapsize, ptr) = match self.alloc_raw_gpuobj(aligned, flags) {
                Ok(v) => v,
                Err(e) => {
                    for (g, p, m) in temp_ib_bos {
                        let _ = self.free_raw_gpuobj(g, Some(p), m);
                    }
                    return Err(e);
                }
            };
            unsafe {
                core::ptr::copy_nonoverlapping(
                    words.as_ptr().cast::<u8>(),
                    ptr,
                    byte_len as usize,
                );
            }
            fence(Ordering::SeqCst);
            let mut sync = KgslGpuobjSync {
                objs: (&mut KgslGpuobjSyncObj {
                    offset: 0,
                    length: byte_len,
                    id,
                    op: KGSL_GPUOBJ_SYNC_GPU,
                } as *mut KgslGpuobjSyncObj) as u64,
                obj_len: size_of::<KgslGpuobjSyncObj>() as u32,
                count: 1,
            };
            let _ = unsafe { raw::ioctl_ptr(raw, IOCTL_KGSL_GPUOBJ_SYNC, &mut sync) };
            // KGSL requires the IB's own gpuobj to appear in objlist as well.
            objs.push(KgslCommandObject {
                offset: 0,
                gpuaddr: iova,
                size: mmapsize,
                flags: KGSL_OBJLIST_MEMOBJ,
                id,
            });
            cmds.push(KgslCommandObject {
                offset: 0,
                gpuaddr: iova,
                size: byte_len,
                flags: KGSL_CMDLIST_IB,
                id,
            });
            temp_ib_bos.push((id, ptr, mmapsize));
        }

        if cmds.is_empty() {
            return Err(IdroidKgslError::InvalidArgument("all IB slices empty"));
        }

        let mut submit = KgslGpuCommand {
            flags: 0,
            cmdbase: cmds.as_ptr() as u64,
            cmdsize: size_of::<KgslCommandObject>() as u32,
            numcmds: cmds.len() as u32,
            objbase: objs.as_ptr() as u64,
            objsize: size_of::<KgslCommandObject>() as u32,
            numobjs: objs.len() as u32,
            synclist: 0,
            syncsize: 0,
            numsyncs: 0,
            context_id: self.context_id,
            timestamp: 0,
        };
        if let Err(e) = unsafe { raw::ioctl_ptr(raw, IOCTL_KGSL_GPU_COMMAND, &mut submit) } {
            for (g, p, m) in temp_ib_bos {
                let _ = self.free_raw_gpuobj(g, Some(p), m);
            }
            return Err(e.into());
        }
        let tok = NmFenceToken::new(
            BackendKind::LinuxMsm as u32,
            self.context_id,
            self.address_space_generation,
            u64::from(submit.timestamp),
        );
        self.last_timestamp = submit.timestamp;
        for (g, p, m) in temp_ib_bos {
            self.pending_ibs.push_back(PendingIbBo {
                fence: tok,
                gpuobj_id: g,
                mmap_ptr: Some(p),
                size_bytes: 0,
                mmapsize: m,
            });
        }
        Ok(tok)
    }

    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    pub fn submit_ibs(
        &mut self,
        _ibs: &[&[u32]],
        _bo_refs: &[NmResourceToken],
    ) -> Result<NmFenceToken, IdroidKgslError> {
        Err(IdroidKgslError::UnsupportedPlatform)
    }

    /// Allocate a raw KGSL GPU object for the NativeAdrenoABI v2 user-client bridge.
    /// Returns `(gpuobj_id, gpu_va, mmapsize)`. No `USE_CPU_MAP`: `mmap_gpuobj` uses
    /// `id << 12` and gives a shared CPU view of the exact same pages.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    pub fn abi_alloc_bo(&self, bytes: u64) -> Result<(u32, u64, u64), IdroidKgslError> {
        let aligned = ((bytes.max(1) + ADRENO740_PAGE_BYTES as u64 - 1)
            / ADRENO740_PAGE_BYTES as u64)
            * ADRENO740_PAGE_BYTES as u64;
        let flags = kgsl_cachemode(KGSL_CACHEMODE_UNCACHED) | kgsl_memalign(12);
        let (id, iova, mmapsize, ptr) = self.alloc_raw_gpuobj(aligned, flags)?;
        let _ = unsafe { raw::munmap_gpuobj(ptr, mmapsize as usize) };
        Ok((id, iova, mmapsize))
    }

    #[cfg(any(target_os = "linux", target_os = "android"))]
    pub fn abi_free_bo(&self, gpuobj_id: u32) -> Result<(), IdroidKgslError> {
        self.free_raw_gpuobj(gpuobj_id, None, 0)
    }

    /// Submit PM4 IBs that already live in KGSL GPU objects (NativeAdrenoABI
    /// Method 5/19/21 carries handles, not inline command words).
    #[cfg(any(target_os = "linux", target_os = "android"))]
    pub fn abi_submit_ibs(
        &mut self,
        ibs: &[(u32, u64, u64)],
        objlist: &[(u32, u64, u64)],
    ) -> Result<u64, IdroidKgslError> {
        if ibs.is_empty() || ibs.len() > 128 {
            return Err(IdroidKgslError::InvalidArgument("ib_count out of range 1..=128"));
        }
        let raw = self.fd.as_raw_fd();
        let mut cmds: Vec<KgslCommandObject> = Vec::with_capacity(ibs.len());
        let mut objs: Vec<KgslCommandObject> = Vec::with_capacity(objlist.len() + ibs.len());
        let mut seen: BTreeMap<u32, usize> = BTreeMap::new();
        for &(id, gpuaddr, size) in objlist {
            if id == 0 || gpuaddr == 0 || size == 0 {
                continue;
            }
            if let Some(&idx) = seen.get(&id) {
                objs[idx].size = objs[idx].size.max(size);
            } else {
                seen.insert(id, objs.len());
                objs.push(KgslCommandObject {
                    offset: 0,
                    gpuaddr,
                    size,
                    flags: KGSL_OBJLIST_MEMOBJ,
                    id,
                });
            }
        }
        for &(id, gpuaddr, bytes) in ibs {
            if id == 0 || gpuaddr == 0 || bytes == 0 {
                continue;
            }
            if let Some(&idx) = seen.get(&id) {
                objs[idx].size = objs[idx].size.max(bytes);
            } else {
                seen.insert(id, objs.len());
                objs.push(KgslCommandObject {
                    offset: 0,
                    gpuaddr,
                    size: bytes,
                    flags: KGSL_OBJLIST_MEMOBJ,
                    id,
                });
            }
            cmds.push(KgslCommandObject {
                offset: 0,
                gpuaddr,
                size: bytes,
                flags: KGSL_CMDLIST_IB,
                id,
            });
        }
        if cmds.is_empty() {
            return Err(IdroidKgslError::InvalidArgument("all IBs empty"));
        }
        let mut submit = KgslGpuCommand {
            flags: 0,
            cmdbase: cmds.as_ptr() as u64,
            cmdsize: size_of::<KgslCommandObject>() as u32,
            numcmds: cmds.len() as u32,
            objbase: objs.as_ptr() as u64,
            objsize: size_of::<KgslCommandObject>() as u32,
            numobjs: objs.len() as u32,
            synclist: 0,
            syncsize: 0,
            numsyncs: 0,
            context_id: self.context_id,
            timestamp: 0,
        };
        unsafe { raw::ioctl_ptr(raw, IOCTL_KGSL_GPU_COMMAND, &mut submit) }?;
        self.last_timestamp = submit.timestamp;
        Ok(u64::from(submit.timestamp))
    }

    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    pub fn abi_alloc_bo(&self, _bytes: u64) -> Result<(u32, u64, u64), IdroidKgslError> {
        Err(IdroidKgslError::UnsupportedPlatform)
    }

    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    pub fn abi_free_bo(&self, _gpuobj_id: u32) -> Result<(), IdroidKgslError> {
        Err(IdroidKgslError::UnsupportedPlatform)
    }

    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    pub fn abi_submit_ibs(
        &mut self,
        _ibs: &[(u32, u64, u64)],
        _objlist: &[(u32, u64, u64)],
    ) -> Result<u64, IdroidKgslError> {
        Err(IdroidKgslError::UnsupportedPlatform)
    }

    #[cfg(any(target_os = "linux", target_os = "android"))]
    pub fn read_retired_timestamp(&self) -> Result<u32, IdroidKgslError> {
        let mut ts = KgslCmdstreamReadtimestampCtxtid {
            context_id: self.context_id,
            ts_type: KGSL_TIMESTAMP_RETIRED,
            timestamp: 0,
        };
        unsafe {
            raw::ioctl_ptr(
                self.fd.as_raw_fd(),
                IOCTL_KGSL_CMDSTREAM_READTIMESTAMP_CTXTID,
                &mut ts,
            )
        }?;
        Ok(ts.timestamp)
    }

    pub fn free_all_bos(&mut self) {
        let tokens: Vec<NmResourceToken> = self.bos.values().map(|b| b.token).collect();
        for t in tokens {
            let _ = self.free_bo(t);
        }
        #[cfg(any(target_os = "linux", target_os = "android"))]
        while let Some(ib) = self.pending_ibs.pop_front() {
            let _ = self.free_raw_gpuobj(ib.gpuobj_id, ib.mmap_ptr, ib.mmapsize);
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
impl Drop for IdroidKgslBackend {
    fn drop(&mut self) {
        self.free_all_bos();
        let mut ctxt = KgslDrawctxtDestroy {
            drawctxt_id: self.context_id,
        };
        let _ = unsafe {
            raw::ioctl_ptr(self.fd.as_raw_fd(), IOCTL_KGSL_DRAWCTXT_DESTROY, &mut ctxt)
        };
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
mod libc_dup {
    use std::os::fd::{FromRawFd, OwnedFd, RawFd};

    unsafe extern "C" {
        #[link_name = "dup"]
        fn libc_dup_sys(oldfd: RawFd) -> RawFd;
    }

    pub unsafe fn dup(fd: RawFd) -> Result<OwnedFd, std::io::Error> {
        let new = unsafe { libc_dup_sys(fd) };
        if new < 0 {
            Err(std::io::Error::last_os_error())
        } else {
            Ok(unsafe { OwnedFd::from_raw_fd(new) })
        }
    }

    unsafe extern "C" {
        #[link_name = "close"]
        fn libc_close(fd: RawFd) -> RawFd;
    }

    pub unsafe fn close(fd: RawFd) {
        let _ = unsafe { libc_close(fd) };
    }
}

impl GpuBackendPrimitives for IdroidKgslBackend {
    type Error = IdroidKgslError;

    fn backend_kind(&self) -> BackendKind {
        BackendKind::LinuxMsm
    }

    fn address_space_generation(&self) -> u64 {
        self.address_space_generation
    }

    fn allocate_or_import(
        &mut self,
        request: &ResourceAllocRequest,
    ) -> Result<NmResourceDescriptor, Self::Error> {
        #[cfg(any(target_os = "linux", target_os = "android"))]
        {
            let aligned = ((request.size_bytes.max(1) + ADRENO740_PAGE_BYTES as u64 - 1)
                / ADRENO740_PAGE_BYTES as u64)
                * ADRENO740_PAGE_BYTES as u64;
            let is_ubwc = request.layout == ImageLayout::Ubwc4 as u16;
            let mut flags = kgsl_cachemode(KGSL_CACHEMODE_UNCACHED)
                | kgsl_memalign(12)
                | KGSL_MEMFLAGS_USE_CPU_MAP;
            if request.visibility.coherency_mode == CoherencyMode::OwnedCoherent as u32 {
                flags = kgsl_cachemode(KGSL_CACHEMODE_WRITEBACK) | kgsl_memalign(12);
            }
            let (gpuobj_id, iova, mmapsize, ptr) = self.alloc_raw_gpuobj(aligned, flags)?;
            if is_ubwc {
                let id = self.next_token_id;
                self.next_token_id += 1;
                let token = NmResourceToken {
                    id,
                    generation: self.address_space_generation as u32,
                    kind: if request.kind == 0 {
                        ResourceKind::Buffer as u16
                    } else {
                        request.kind
                    },
                    flags: 0,
                };
                let vis = NmVisibilityContract {
                    coherency_mode: CoherencyMode::OwnedCoherent as u32,
                    cpu_access_mask: 3,
                    gpu_access_mask: 3,
                    capability_flags: visibility_flags::UBWC_APPROVED_BY_BACKEND
                        | visibility_flags::GMEM_APPROVED_BY_BACKEND,
                };
                let desc = NmResourceDescriptor {
                    token,
                    gpu_addr: NmGpuAddress {
                        va: iova,
                        address_space_generation: self.address_space_generation,
                        size_bytes: aligned,
                        align_bytes: ADRENO740_PAGE_BYTES,
                        flags: 0,
                    },
                    visibility: vis,
                    layout: request.layout,
                    pixel_format: if request.pixel_format == 0 {
                        PixelFormat::None as u16
                    } else {
                        request.pixel_format
                    },
                    width: request.width,
                    height: request.height,
                    stride_bytes: request.stride_bytes,
                };
                self.bos.insert(
                    id,
                    KgslBo {
                        token,
                        gpuobj_id,
                        iova,
                        size_bytes: aligned,
                        mmapsize,
                        mmap_ptr: Some(ptr),
                        owned_fd: None,
                        descriptor: desc,
                    },
                );
                return Ok(desc);
            }

            let id = self.next_token_id;
            self.next_token_id += 1;
            let token = NmResourceToken {
                id,
                generation: self.address_space_generation as u32,
                kind: if request.kind == 0 {
                    ResourceKind::Buffer as u16
                } else {
                    request.kind
                },
                flags: 0,
            };
            let vis = NmVisibilityContract {
                coherency_mode: CoherencyMode::NonCoherent as u32,
                cpu_access_mask: 3,
                gpu_access_mask: 3,
                capability_flags: visibility_flags::REQUIRES_CPU_CLEAN_BEFORE_GPU
                    | visibility_flags::REQUIRES_CPU_INVALIDATE_AFTER_GPU
                    | if self.hw.gmem_bytes >= 3 * 1024 * 1024 {
                        visibility_flags::GMEM_APPROVED_BY_BACKEND
                    } else {
                        0
                    },
            };
            let desc = NmResourceDescriptor {
                token,
                gpu_addr: NmGpuAddress {
                    va: iova,
                    address_space_generation: self.address_space_generation,
                    size_bytes: aligned,
                    align_bytes: ADRENO740_PAGE_BYTES,
                    flags: 0,
                },
                visibility: vis,
                layout: if request.layout == 0 {
                    ImageLayout::Linear as u16
                } else {
                    request.layout
                },
                pixel_format: if request.pixel_format == 0 {
                    PixelFormat::None as u16
                } else {
                    request.pixel_format
                },
                width: request.width,
                height: request.height,
                stride_bytes: request.stride_bytes,
            };
            self.bos.insert(
                id,
                KgslBo {
                    token,
                    gpuobj_id,
                    iova,
                    size_bytes: aligned,
                    mmapsize,
                    mmap_ptr: Some(ptr),
                    owned_fd: None,
                    descriptor: desc,
                },
            );
            Ok(desc)
        }
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        {
            let _ = request;
            Err(IdroidKgslError::UnsupportedPlatform)
        }
    }

    fn make_gpu_visible(&mut self, token: NmResourceToken) -> Result<(), Self::Error> {
        #[cfg(any(target_os = "linux", target_os = "android"))]
        {
            let bo = *self.bos.get(&token.id).ok_or(IdroidKgslError::UnknownBo(token))?;
            if bo.token != token {
                return Err(IdroidKgslError::UnknownBo(token));
            }
            fence(Ordering::SeqCst);
            let mut obj = KgslGpuobjSyncObj {
                offset: 0,
                length: bo.size_bytes,
                id: bo.gpuobj_id,
                op: KGSL_GPUOBJ_SYNC_GPU,
            };
            let mut sync = KgslGpuobjSync {
                objs: (&mut obj as *mut KgslGpuobjSyncObj) as u64,
                obj_len: size_of::<KgslGpuobjSyncObj>() as u32,
                count: 1,
            };
            unsafe { raw::ioctl_ptr(self.fd.as_raw_fd(), IOCTL_KGSL_GPUOBJ_SYNC, &mut sync) }?;
            Ok(())
        }
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        {
            let _ = token;
            Err(IdroidKgslError::UnsupportedPlatform)
        }
    }

    fn make_cpu_visible(&mut self, token: NmResourceToken) -> Result<(), Self::Error> {
        #[cfg(any(target_os = "linux", target_os = "android"))]
        {
            let bo = *self.bos.get(&token.id).ok_or(IdroidKgslError::UnknownBo(token))?;
            if bo.token != token {
                return Err(IdroidKgslError::UnknownBo(token));
            }
            let mut obj = KgslGpuobjSyncObj {
                offset: 0,
                length: bo.size_bytes,
                id: bo.gpuobj_id,
                op: KGSL_GPUOBJ_SYNC_CPU,
            };
            let mut sync = KgslGpuobjSync {
                objs: (&mut obj as *mut KgslGpuobjSyncObj) as u64,
                obj_len: size_of::<KgslGpuobjSyncObj>() as u32,
                count: 1,
            };
            unsafe { raw::ioctl_ptr(self.fd.as_raw_fd(), IOCTL_KGSL_GPUOBJ_SYNC, &mut sync) }?;
            fence(Ordering::SeqCst);
            Ok(())
        }
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        {
            let _ = token;
            Err(IdroidKgslError::UnsupportedPlatform)
        }
    }

    fn submit(
        &mut self,
        batch_bytes: &[u8],
        _wait_fences: &[NmFenceToken],
    ) -> Result<NmFenceToken, Self::Error> {
        if batch_bytes.is_empty() || batch_bytes.len() % 4 != 0 {
            return Err(IdroidKgslError::InvalidArgument(
                "PM4 IB bytes must be non-empty 4-byte multiple",
            ));
        }
        let words: Vec<u32> = batch_bytes
            .chunks_exact(4)
            .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .collect();
        let refs: Vec<NmResourceToken> = self.bos.values().map(|b| b.token).collect();
        self.submit_ibs(&[&words], &refs)
    }

    fn wait(&mut self, fence_tok: NmFenceToken, timeout_ns: u64) -> Result<bool, Self::Error> {
        #[cfg(any(target_os = "linux", target_os = "android"))]
        {
            if fence_tok.backend_kind != BackendKind::LinuxMsm as u32 {
                return Err(IdroidKgslError::InvalidArgument("wrong backend_kind for KGSL wait"));
            }
            if fence_tok.generation != self.address_space_generation {
                return Err(IdroidKgslError::StaleGeneration {
                    expected: self.address_space_generation,
                    got: fence_tok.generation,
                });
            }
            let timeout_ms = (timeout_ns / 1_000_000).clamp(1, u32::MAX as u64) as u32;
            let mut w = KgslDeviceWaitTimestampCtxtid {
                context_id: self.context_id,
                timestamp: fence_tok.value as u32,
                timeout: timeout_ms,
            };
            match unsafe {
                raw::ioctl_ptr(
                    self.fd.as_raw_fd(),
                    IOCTL_KGSL_DEVICE_WAITTIMESTAMP_CTXTID,
                    &mut w,
                )
            } {
                Ok(()) => {
                    self.retire(fence_tok)?;
                    Ok(true)
                }
                Err(e) if e.raw_os_error() == Some(110) => Err(IdroidKgslError::GpuHang {
                    fence: fence_tok,
                }),
                Err(e) => Err(e.into()),
            }
        }
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        {
            let _ = (fence_tok, timeout_ns);
            Err(IdroidKgslError::UnsupportedPlatform)
        }
    }

    fn retire(&mut self, completed_fence: NmFenceToken) -> Result<Vec<NmResourceToken>, Self::Error> {
        let mut remaining = std::collections::VecDeque::with_capacity(self.pending_ibs.len());
        while let Some(ib) = self.pending_ibs.pop_front() {
            if ib.fence.value <= completed_fence.value {
                #[cfg(any(target_os = "linux", target_os = "android"))]
                let _ = self.free_raw_gpuobj(ib.gpuobj_id, ib.mmap_ptr, ib.mmapsize);
            } else {
                remaining.push_back(ib);
            }
        }
        self.pending_ibs = remaining;
        Ok(Vec::new())
    }
}
