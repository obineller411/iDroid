// SPDX-License-Identifier: GPL-3.0-or-later
// Verify IOCTL_KGSL_GPU_COMMAND with a minimal A740 CP_NOP IB.
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <unistd.h>
#define KGSL_IOC_TYPE 0x09
#define IOC(dir, ty, nr, size) ((((dir)&3u)<<30)|(((size)&0x3fffu)<<16)|(((ty)&0xffu)<<8)|((nr)&0xffu))
#define KGSL_IOWR(nr,T) IOC(3u,KGSL_IOC_TYPE,nr,sizeof(T))
#define KGSL_IOW(nr,T) IOC(1u,KGSL_IOC_TYPE,nr,sizeof(T))
struct kgsl_drawctxt_create { uint32_t flags, drawctxt_id; };
struct kgsl_gpuobj_alloc { uint64_t size,flags,va_len,mmapsize; uint32_t id,metadata_len; uint64_t metadata; };
struct kgsl_gpuobj_info { uint64_t gpuaddr,flags,size,va_len,va_addr; uint32_t id; };
struct kgsl_gpuobj_free { uint64_t flags,priv; uint32_t id,event_type,len; };
struct kgsl_command_object { uint64_t offset,gpuaddr,size; uint32_t flags,id; };
struct kgsl_gpu_command {
    uint64_t flags, cmdbase; uint32_t cmdsize,numcmds;
    uint64_t objbase; uint32_t objsize,numobjs;
    uint64_t synclist; uint32_t syncsize,numsyncs;
    uint32_t context_id,timestamp;
};
struct kgsl_device_waittimestamp_ctxtid { uint32_t context_id,timestamp,timeout; };
#define IOCTL_KGSL_DRAWCTXT_CREATE KGSL_IOWR(0x13, struct kgsl_drawctxt_create)
#define IOCTL_KGSL_GPUOBJ_ALLOC KGSL_IOWR(0x45, struct kgsl_gpuobj_alloc)
#define IOCTL_KGSL_GPUOBJ_FREE KGSL_IOW(0x46, struct kgsl_gpuobj_free)
#define IOCTL_KGSL_GPUOBJ_INFO KGSL_IOWR(0x47, struct kgsl_gpuobj_info)
#define IOCTL_KGSL_GPU_COMMAND KGSL_IOWR(0x4a, struct kgsl_gpu_command)
#define IOCTL_KGSL_DEVICE_WAITTIMESTAMP_CTXTID KGSL_IOW(0x07, struct kgsl_device_waittimestamp_ctxtid)
#define KGSL_CMDLIST_IB 1u
#define KGSL_OBJLIST_MEMOBJ 8u
int main(void) {
    int fd = open("/dev/kgsl-3d0", O_RDWR);
    struct kgsl_drawctxt_create c = { 0x10|0x02|0x40|(5u<<20), 0xffffffff };
    if (ioctl(fd, IOCTL_KGSL_DRAWCTXT_CREATE, &c) < 0) { printf("CTXT_FAIL %d\n", errno); return 1; }
    printf("CTXT id=%u\n", c.drawctxt_id);
    struct kgsl_gpuobj_alloc a = { .size = 4096, .flags = (1ULL<<26) | (12ULL<<16) };
    if (ioctl(fd, IOCTL_KGSL_GPUOBJ_ALLOC, &a) < 0) { printf("ALLOC_FAIL %d\n", errno); return 1; }
    struct kgsl_gpuobj_info oi = { .id = a.id };
    ioctl(fd, IOCTL_KGSL_GPUOBJ_INFO, &oi);
    printf("BO id=%u gpuaddr=0x%llx mmapsize=%llu\n", a.id, (unsigned long long)oi.gpuaddr, (unsigned long long)a.mmapsize);
    uint32_t *p = mmap(NULL, a.mmapsize, PROT_READ|PROT_WRITE, MAP_SHARED, fd, (off_t)((uint64_t)a.id << 12));
    if (p == MAP_FAILED) { printf("MMAP_FAIL %d\n", errno); return 1; }
    p[0] = 0x70100000u; /* CP_NOP, count 0 */
    p[1] = 0x70100000u;
    __builtin___clear_cache((char*)p, (char*)(p+2));
    struct kgsl_command_object cmd = { 0, oi.gpuaddr, 8, KGSL_CMDLIST_IB, a.id };
    struct kgsl_command_object obj = { 0, oi.gpuaddr, a.mmapsize, KGSL_OBJLIST_MEMOBJ, a.id };
    struct kgsl_gpu_command g = { 0, (uint64_t)(uintptr_t)&cmd, sizeof(cmd), 1,
                                  (uint64_t)(uintptr_t)&obj, sizeof(obj), 1,
                                  0, 0, 0, c.drawctxt_id, 0 };
    int rc = ioctl(fd, IOCTL_KGSL_GPU_COMMAND, &g);
    printf("GPU_COMMAND -> rc=%d errno=%d timestamp=%u\n", rc, errno, g.timestamp);
    if (rc == 0) {
        struct kgsl_device_waittimestamp_ctxtid w = { c.drawctxt_id, g.timestamp, 1000 };
        rc = ioctl(fd, IOCTL_KGSL_DEVICE_WAITTIMESTAMP_CTXTID, &w);
        printf("WAITTIMESTAMP(%u) -> rc=%d errno=%d\n", g.timestamp, rc, errno);
    }
    munmap(p, a.mmapsize);
    struct kgsl_gpuobj_free f = { .id = a.id };
    ioctl(fd, IOCTL_KGSL_GPUOBJ_FREE, &f);
    close(fd);
    return 0;
}
