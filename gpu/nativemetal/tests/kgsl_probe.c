// SPDX-License-Identifier: GPL-3.0-or-later
// Real-device KGSL ABI probe for the NativeMetal -> iDroid port.
// Verifies ioctl numbers and struct layouts on the target phone before wiring gpu-host.
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <unistd.h>

#define KGSL_IOC_TYPE 0x09
#define IOC_WRITE 1u
#define IOC_READ 2u
#define IOC(dir, ty, nr, size) \
    ((((dir) & 3u) << 30) | (((size) & 0x3fffu) << 16) | (((ty) & 0xffu) << 8) | ((nr) & 0xffu))
#define KGSL_IOWR(nr, T) IOC(IOC_READ | IOC_WRITE, KGSL_IOC_TYPE, nr, sizeof(T))
#define KGSL_IOW(nr, T) IOC(IOC_WRITE, KGSL_IOC_TYPE, nr, sizeof(T))
#define KGSL_IOR(nr, T) IOC(IOC_READ, KGSL_IOC_TYPE, nr, sizeof(T))

struct kgsl_device_info {
    uint32_t device_id, chip_id, mmu_enabled;
    size_t gmem_gpubaseaddr;
    uint32_t gpu_id;
    size_t gmem_sizebytes;
};
struct kgsl_sp_generic_mem { uint64_t local, pvt; };
struct kgsl_device_getproperty { uint32_t type; void *value; size_t sizebytes; };
struct kgsl_drawctxt_create { uint32_t flags, drawctxt_id; };
struct kgsl_gpuobj_alloc {
    uint64_t size, flags, va_len, mmapsize;
    uint32_t id, metadata_len;
    uint64_t metadata;
};
struct kgsl_gpuobj_info {
    uint64_t gpuaddr, flags, size, va_len, va_addr;
    uint32_t id;
};
struct kgsl_gpuobj_free {
    uint64_t flags, priv;
    uint32_t id, event_type, len;
};
struct kgsl_cmdstream_readtimestamp_ctxtid { uint32_t context_id, type, timestamp; };

#define IOCTL_KGSL_DEVICE_GETPROPERTY KGSL_IOWR(0x02, struct kgsl_device_getproperty)
#define IOCTL_KGSL_DRAWCTXT_CREATE KGSL_IOWR(0x13, struct kgsl_drawctxt_create)
#define IOCTL_KGSL_CMDSTREAM_READTIMESTAMP_CTXTID \
    KGSL_IOR(0x16, struct kgsl_cmdstream_readtimestamp_ctxtid)
#define IOCTL_KGSL_GPUOBJ_ALLOC KGSL_IOWR(0x45, struct kgsl_gpuobj_alloc)
#define IOCTL_KGSL_GPUOBJ_FREE KGSL_IOW(0x46, struct kgsl_gpuobj_free)
#define IOCTL_KGSL_GPUOBJ_INFO KGSL_IOWR(0x47, struct kgsl_gpuobj_info)

#define KGSL_PROP_DEVICE_INFO 0x1
#define KGSL_PROP_SP_GENERIC_MEM 0x14
#define KGSL_PROP_HIGHEST_BANK_BIT 0x17
#define KGSL_PROP_UBWC_MODE 0x1B

int main(void) {
    int fd = open("/dev/kgsl-3d0", O_RDWR);
    if (fd < 0) { printf("OPEN_FAIL errno=%d (%s)\n", errno, strerror(errno)); return 1; }
    printf("OPEN_OK fd=%d\n", fd);

    struct kgsl_device_info info = {0};
    struct kgsl_device_getproperty gp = { KGSL_PROP_DEVICE_INFO, &info, sizeof(info) };
    if (ioctl(fd, IOCTL_KGSL_DEVICE_GETPROPERTY, &gp) < 0)
        printf("GETPROP_DEVICE_INFO_FAIL errno=%d\n", errno);
    else
        printf("DEVICE_INFO device=%u chip_id=0x%08x gpu_id=%u mmu=%u gmem_base=0x%zx gmem_bytes=%zu\n",
               info.device_id, info.chip_id, info.gpu_id, info.mmu_enabled,
               info.gmem_gpubaseaddr, info.gmem_sizebytes);

    uint32_t bank = 0, ubwc = 0;
    gp = (struct kgsl_device_getproperty){ KGSL_PROP_HIGHEST_BANK_BIT, &bank, sizeof(bank) };
    if (ioctl(fd, IOCTL_KGSL_DEVICE_GETPROPERTY, &gp) == 0) printf("HIGHEST_BANK_BIT=%u\n", bank);
    else printf("HIGHEST_BANK_BIT_FAIL errno=%d\n", errno);
    gp = (struct kgsl_device_getproperty){ KGSL_PROP_UBWC_MODE, &ubwc, sizeof(ubwc) };
    if (ioctl(fd, IOCTL_KGSL_DEVICE_GETPROPERTY, &gp) == 0) printf("UBWC_MODE=%u\n", ubwc);
    else printf("UBWC_MODE_FAIL errno=%d\n", errno);

    struct kgsl_sp_generic_mem sp = {0};
    gp = (struct kgsl_device_getproperty){ KGSL_PROP_SP_GENERIC_MEM, &sp, sizeof(sp) };
    if (ioctl(fd, IOCTL_KGSL_DEVICE_GETPROPERTY, &gp) == 0)
        printf("SP_GENERIC_MEM local=0x%llx pvt=0x%llx\n",
               (unsigned long long)sp.local, (unsigned long long)sp.pvt);

    struct kgsl_drawctxt_create ctxt = { 0x40 | (5u << 20), 0xffffffff };
    if (ioctl(fd, IOCTL_KGSL_DRAWCTXT_CREATE, &ctxt) < 0)
        printf("DRAWCTXT_CREATE_FAIL errno=%d\n", errno);
    else printf("DRAWCTXT_CREATE_OK id=%u\n", ctxt.drawctxt_id);

    struct kgsl_gpuobj_alloc alloc = { .size = 4096, .flags = (1ULL << 26) };
    if (ioctl(fd, IOCTL_KGSL_GPUOBJ_ALLOC, &alloc) < 0)
        printf("GPUOBJ_ALLOC_FAIL errno=%d\n", errno);
    else {
        printf("GPUOBJ_ALLOC_OK id=%u mmapsize=%llu\n", alloc.id,
               (unsigned long long)alloc.mmapsize);
        struct kgsl_gpuobj_info oi = { .id = alloc.id };
        if (ioctl(fd, IOCTL_KGSL_GPUOBJ_INFO, &oi) < 0)
            printf("GPUOBJ_INFO_FAIL errno=%d\n", errno);
        else printf("GPUOBJ_INFO gpuaddr=0x%llx size=%llu\n",
                    (unsigned long long)oi.gpuaddr, (unsigned long long)oi.size);
        void *p = mmap(NULL, alloc.mmapsize, PROT_READ | PROT_WRITE, MAP_SHARED, fd,
                       (off_t)(((uint64_t)alloc.id) << 32));
        if (p == MAP_FAILED) printf("MMAP_FAIL errno=%d\n", errno);
        else { printf("MMAP_OK ptr=%p\n", p); munmap(p, alloc.mmapsize); }
        struct kgsl_gpuobj_free fr = { .id = alloc.id };
        if (ioctl(fd, IOCTL_KGSL_GPUOBJ_FREE, &fr) < 0)
            printf("GPUOBJ_FREE_FAIL errno=%d\n", errno);
        else printf("GPUOBJ_FREE_OK\n");
    }

    struct kgsl_cmdstream_readtimestamp_ctxtid ts = { ctxt.drawctxt_id, 2, 0 };
    if (ioctl(fd, IOCTL_KGSL_CMDSTREAM_READTIMESTAMP_CTXTID, &ts) < 0)
        printf("READTIMESTAMP_FAIL errno=%d\n", errno);
    else printf("READTIMESTAMP_OK retired=%u\n", ts.timestamp);

    close(fd);
    printf("PROBE_DONE\n");
    return 0;
}
