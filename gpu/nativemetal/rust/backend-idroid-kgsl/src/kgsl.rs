// SPDX-License-Identifier: GPL-3.0-or-later
//! Exact Linux `uapi/msm_kgsl.h` ioctl ABI for Qualcomm KGSL (`/dev/kgsl-3d0`).
//!
//! iDroid runs as an unprivileged Android app (`u:r:untrusted_app`), so
//! `/dev/dri/renderD128` (`u:object_r:graphics_device:s0`) is denied by SELinux
//! while `/dev/kgsl-3d0` (`u:object_r:gpu_device:s0`) is accessible. NativeMetal's
//! upstream `backend-linux-msm` therefore cannot be used directly on iDroid; this
//! module implements the same contract over KGSL ioctls.
//!
//! ABI source: `kernel/msm-modules/graphics/include/uapi/linux/msm_kgsl.h`
//! (KGSL_VERSION_MAJOR 3, MINOR 14), verified bit-exact for arm64.

use core::mem::size_of;

pub const DEFAULT_KGSL_DEVICE: &str = "/dev/kgsl-3d0";
pub const KGSL_IOC_TYPE: u32 = 0x09;

const IOC_WRITE: u32 = 1;
const IOC_READ: u32 = 2;
const IOC_READ_WRITE: u32 = IOC_READ | IOC_WRITE;

const fn ioc(dir: u32, ty: u32, nr: u32, size: usize) -> u64 {
    (((dir & 0x3) << 30) | (((size as u32) & 0x3FFF) << 16) | ((ty & 0xFF) << 8) | (nr & 0xFF))
        as u64
}

const fn kgsl_iow<T>(nr: u32) -> u64 {
    ioc(IOC_WRITE, KGSL_IOC_TYPE, nr, size_of::<T>())
}

const fn kgsl_iowr<T>(nr: u32) -> u64 {
    ioc(IOC_READ_WRITE, KGSL_IOC_TYPE, nr, size_of::<T>())
}

// enum kgsl_property_type
pub const KGSL_PROP_DEVICE_INFO: u32 = 0x1;
pub const KGSL_PROP_HIGHEST_BANK_BIT: u32 = 0x17;
pub const KGSL_PROP_UBWC_MODE: u32 = 0x1B;
pub const KGSL_PROP_SP_GENERIC_MEM: u32 = 0x14;
pub const KGSL_PROP_GPU_VA64_SIZE: u32 = 0x2C;
pub const KGSL_PROP_UCHE_TRAP_BASE: u32 = 0x2F;

// enum kgsl_user_mem_type
pub const KGSL_USER_MEM_TYPE_ION: u32 = 0x3;
pub const KGSL_USER_MEM_TYPE_DMABUF: u32 = 0x3;

// KGSL_MEMFLAGS_*
pub const KGSL_MEMFLAGS_USE_CPU_MAP: u64 = 1 << 28;
pub const KGSL_MEMFLAGS_IOCOHERENT: u64 = 1 << 31;
pub const KGSL_CACHEMODE_MASK: u64 = 0x0C00_0000;
pub const KGSL_CACHEMODE_SHIFT: u32 = 26;
pub const KGSL_CACHEMODE_WRITECOMBINE: u64 = 0;
pub const KGSL_CACHEMODE_UNCACHED: u64 = 1;
pub const KGSL_CACHEMODE_WRITETHROUGH: u64 = 2;
pub const KGSL_CACHEMODE_WRITEBACK: u64 = 3;
pub const KGSL_MEMALIGN_MASK: u64 = 0x00FF_0000;
pub const KGSL_MEMALIGN_SHIFT: u32 = 16;
pub const KGSL_MEMTYPE_MASK: u64 = 0x0000_FF00;
pub const KGSL_MEMTYPE_SHIFT: u32 = 8;
pub const KGSL_MEMTYPE_COMMAND: u64 = 16;

pub const fn kgsl_cachemode(flags: u64) -> u64 {
    (flags << KGSL_CACHEMODE_SHIFT) & KGSL_CACHEMODE_MASK
}

pub const fn kgsl_memalign(log2_align: u64) -> u64 {
    (log2_align << KGSL_MEMALIGN_SHIFT) & KGSL_MEMALIGN_MASK
}

pub const fn kgsl_memtype(ty: u64) -> u64 {
    (ty << KGSL_MEMTYPE_SHIFT) & KGSL_MEMTYPE_MASK
}

// KGSL_CONTEXT_*
pub const KGSL_CONTEXT_SAVE_GMEM: u32 = 0x0000_0001;
pub const KGSL_CONTEXT_NO_GMEM_ALLOC: u32 = 0x0000_0002;
pub const KGSL_CONTEXT_PREAMBLE: u32 = 0x0000_0010;
pub const KGSL_CONTEXT_PER_CONTEXT_TS: u32 = 0x0000_0040;
pub const KGSL_CONTEXT_TYPE_MASK: u32 = 0x01F0_0000;
pub const KGSL_CONTEXT_TYPE_SHIFT: u32 = 20;
pub const KGSL_CONTEXT_TYPE_GL: u32 = 1;
pub const KGSL_CONTEXT_TYPE_VK: u32 = 5;
pub const KGSL_CONTEXT_TYPE_UNKNOWN: u32 = 0x1E;
pub const KGSL_CONTEXT_INVALID: u32 = 0xFFFF_FFFF;

// KGSL_CMDLIST_* / KGSL_OBJLIST_*
pub const KGSL_CMDLIST_IB: u32 = 0x0000_0001;
pub const KGSL_CMDLIST_CTXTSWITCH_PREAMBLE: u32 = 0x0000_0002;
pub const KGSL_CMDLIST_IB_PREAMBLE: u32 = 0x0000_0004;
pub const KGSL_OBJLIST_MEMOBJ: u32 = 0x0000_0008;
pub const KGSL_OBJLIST_PROFILE: u32 = 0x0000_0010;

// KGSL_CMD_SYNCPOINT_TYPE_*
pub const KGSL_CMD_SYNCPOINT_TYPE_TIMESTAMP: u32 = 0;
pub const KGSL_CMD_SYNCPOINT_TYPE_FENCE: u32 = 1;
pub const KGSL_CMD_SYNCPOINT_TYPE_TIMELINE: u32 = 2;

// KGSL_GPUOBJ_SYNC_* cache maintenance directions
pub const KGSL_GPUOBJ_SYNC_GPU: u32 = 1;
pub const KGSL_GPUOBJ_SYNC_CPU: u32 = 2;

// enum kgsl_timestamp_type
pub const KGSL_TIMESTAMP_CONSUMED: u32 = 0x1;
pub const KGSL_TIMESTAMP_RETIRED: u32 = 0x2;
pub const KGSL_TIMESTAMP_QUEUED: u32 = 0x3;

// KGSL_GPUOBJ_FREE_ON_EVENT / events
pub const KGSL_GPUOBJ_FREE_ON_EVENT: u64 = 1;
pub const KGSL_GPU_EVENT_TIMESTAMP: u32 = 1;
pub const KGSL_GPU_EVENT_FENCE: u32 = 2;

#[repr(C)]
#[derive(Debug, Default, Clone, Copy)]
pub struct KgslDeviceInfo {
    pub device_id: u32,
    pub chip_id: u32,
    pub mmu_enabled: u32,
    pub gmem_gpubaseaddr: usize,
    pub gpu_id: u32,
    pub gmem_sizebytes: usize,
}

#[repr(C)]
#[derive(Debug, Default, Clone, Copy)]
pub struct KgslSpGenericMem {
    pub local: u64,
    pub pvt: u64,
}

#[repr(C)]
#[derive(Debug, Default, Clone, Copy)]
pub struct KgslDeviceGetProperty {
    pub ptype: u32,
    pub value: *mut core::ffi::c_void,
    pub sizebytes: usize,
}

#[repr(C)]
#[derive(Debug, Default, Clone, Copy)]
pub struct KgslDeviceWaitTimestampCtxtid {
    pub context_id: u32,
    pub timestamp: u32,
    pub timeout: u32,
}

#[repr(C)]
#[derive(Debug, Default, Clone, Copy)]
pub struct KgslCmdstreamReadtimestampCtxtid {
    pub context_id: u32,
    pub ts_type: u32,
    pub timestamp: u32,
}

#[repr(C)]
#[derive(Debug, Default, Clone, Copy)]
pub struct KgslDrawctxtCreate {
    pub flags: u32,
    pub drawctxt_id: u32,
}

#[repr(C)]
#[derive(Debug, Default, Clone, Copy)]
pub struct KgslDrawctxtDestroy {
    pub drawctxt_id: u32,
}

#[repr(C)]
#[derive(Debug, Default, Clone, Copy)]
pub struct KgslGpuobjAlloc {
    pub size: u64,
    pub flags: u64,
    pub va_len: u64,
    pub mmapsize: u64,
    pub id: u32,
    pub metadata_len: u32,
    pub metadata: u64,
}

#[repr(C)]
#[derive(Debug, Default, Clone, Copy)]
pub struct KgslGpuobjInfo {
    pub gpuaddr: u64,
    pub flags: u64,
    pub size: u64,
    pub va_len: u64,
    pub va_addr: u64,
    pub id: u32,
}

#[repr(C)]
#[derive(Debug, Default, Clone, Copy)]
pub struct KgslGpuobjImportDmaBuf {
    pub fd: i32,
}

#[repr(C)]
#[derive(Debug, Default, Clone, Copy)]
pub struct KgslGpuobjImport {
    pub priv_data: u64,
    pub priv_len: u64,
    pub flags: u64,
    pub import_type: u32,
    pub id: u32,
}

#[repr(C)]
#[derive(Debug, Default, Clone, Copy)]
pub struct KgslGpuobjFree {
    pub flags: u64,
    pub priv_data: u64,
    pub id: u32,
    pub event_type: u32,
    pub len: u32,
}

#[repr(C)]
#[derive(Debug, Default, Clone, Copy)]
pub struct KgslGpuobjSyncObj {
    pub offset: u64,
    pub length: u64,
    pub id: u32,
    pub op: u32,
}

#[repr(C)]
#[derive(Debug, Default, Clone, Copy)]
pub struct KgslGpuobjSync {
    pub objs: u64,
    pub obj_len: u32,
    pub count: u32,
}

#[repr(C)]
#[derive(Debug, Default, Clone, Copy)]
pub struct KgslCommandObject {
    pub offset: u64,
    pub gpuaddr: u64,
    pub size: u64,
    pub flags: u32,
    pub id: u32,
}

#[repr(C)]
#[derive(Debug, Default, Clone, Copy)]
pub struct KgslCommandSyncpoint {
    pub priv_data: u64,
    pub size: u64,
    pub syncpoint_type: u32,
}

#[repr(C)]
#[derive(Debug, Default, Clone, Copy)]
pub struct KgslGpuCommand {
    pub flags: u64,
    pub cmdbase: u64,
    pub cmdsize: u32,
    pub numcmds: u32,
    pub objbase: u64,
    pub objsize: u32,
    pub numobjs: u32,
    pub synclist: u64,
    pub syncsize: u32,
    pub numsyncs: u32,
    pub context_id: u32,
    pub timestamp: u32,
}

pub const IOCTL_KGSL_DEVICE_GETPROPERTY: u64 = kgsl_iowr::<KgslDeviceGetProperty>(0x2);
pub const IOCTL_KGSL_DEVICE_WAITTIMESTAMP_CTXTID: u64 =
    kgsl_iow::<KgslDeviceWaitTimestampCtxtid>(0x7);
pub const IOCTL_KGSL_DRAWCTXT_CREATE: u64 = kgsl_iowr::<KgslDrawctxtCreate>(0x13);
pub const IOCTL_KGSL_DRAWCTXT_DESTROY: u64 = kgsl_iow::<KgslDrawctxtDestroy>(0x14);
// The upstream 5.15 UAPI header declares this as _IOR, but the kernel's
// kgsl_ioctl_copy_in only copies `context_id`/`type` when IOC_IN is set.
// Verified on the device: _IOWR succeeds, _IOR returns EINVAL.
pub const IOCTL_KGSL_CMDSTREAM_READTIMESTAMP_CTXTID: u64 =
    kgsl_iowr::<KgslCmdstreamReadtimestampCtxtid>(0x16);
pub const IOCTL_KGSL_GPUOBJ_ALLOC: u64 = kgsl_iowr::<KgslGpuobjAlloc>(0x45);
pub const IOCTL_KGSL_GPUOBJ_FREE: u64 = kgsl_iow::<KgslGpuobjFree>(0x46);
pub const IOCTL_KGSL_GPUOBJ_INFO: u64 = kgsl_iowr::<KgslGpuobjInfo>(0x47);
pub const IOCTL_KGSL_GPUOBJ_IMPORT: u64 = kgsl_iowr::<KgslGpuobjImport>(0x48);
pub const IOCTL_KGSL_GPUOBJ_SYNC: u64 = kgsl_iow::<KgslGpuobjSync>(0x49);
pub const IOCTL_KGSL_GPU_COMMAND: u64 = kgsl_iowr::<KgslGpuCommand>(0x4A);

const _: () = {
    assert!(size_of::<KgslDeviceInfo>() == 40);
    assert!(size_of::<KgslDeviceGetProperty>() == 24);
    assert!(size_of::<KgslDeviceWaitTimestampCtxtid>() == 12);
    assert!(size_of::<KgslDrawctxtCreate>() == 8);
    assert!(size_of::<KgslGpuobjAlloc>() == 48);
    assert!(size_of::<KgslGpuobjInfo>() == 48);
    assert!(size_of::<KgslGpuobjImport>() == 32);
    assert!(size_of::<KgslGpuobjFree>() == 32);
    assert!(size_of::<KgslGpuobjSyncObj>() == 24);
    assert!(size_of::<KgslGpuobjSync>() == 16);
    assert!(size_of::<KgslCommandObject>() == 32);
    assert!(size_of::<KgslCommandSyncpoint>() == 24);
    assert!(size_of::<KgslGpuCommand>() == 64);
};

#[cfg(any(target_os = "linux", target_os = "android"))]
pub mod raw {
    use core::ffi::{c_int, c_ulong, c_void};
    use std::io;

    pub const PROT_READ: c_int = 0x1;
    pub const PROT_WRITE: c_int = 0x2;
    pub const MAP_SHARED: c_int = 0x01;
    pub const MAP_FAILED: *mut c_void = !0usize as *mut c_void;

    unsafe extern "C" {
        fn ioctl(fd: c_int, request: c_ulong, ...) -> c_int;
        fn mmap(
            addr: *mut c_void,
            length: usize,
            prot: c_int,
            flags: c_int,
            fd: c_int,
            offset: i64,
        ) -> *mut c_void;
        fn munmap(addr: *mut c_void, length: usize) -> c_int;
    }

    pub unsafe fn ioctl_ptr<T>(fd: c_int, req: u64, arg: *mut T) -> io::Result<()> {
        let rc = unsafe { ioctl(fd, req as c_ulong, arg) };
        if rc < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    /// Adreno 740 / Android 17 KGSL maps a gpuobj at `id << PAGE_SHIFT`.
    /// Verified on device: `(id << 32)` returns EINVAL, `(id << 12)` succeeds.
    pub unsafe fn mmap_gpuobj(fd: c_int, id: u32, len: usize) -> io::Result<*mut u8> {
        let offset = ((id as u64) << 12) as i64;
        let ptr = unsafe {
            mmap(
                core::ptr::null_mut(),
                len,
                PROT_READ | PROT_WRITE,
                MAP_SHARED,
                fd,
                offset,
            )
        };
        if ptr == MAP_FAILED || ptr.is_null() {
            Err(io::Error::last_os_error())
        } else {
            Ok(ptr.cast::<u8>())
        }
    }

    pub unsafe fn munmap_gpuobj(ptr: *mut u8, len: usize) -> io::Result<()> {
        let rc = unsafe { munmap(ptr.cast::<c_void>(), len) };
        if rc < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }
}
