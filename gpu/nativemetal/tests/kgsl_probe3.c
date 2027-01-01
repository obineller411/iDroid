// SPDX-License-Identifier: GPL-3.0-or-later
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <unistd.h>
#define KGSL_IOC_TYPE 0x09
#define IOC(dir, ty, nr, size) ((((dir)&3u)<<30)|(((size)&0x3fffu)<<16)|(((ty)&0xffu)<<8)|((nr)&0xffu))
#define KGSL_IOWR(nr,T) IOC(3u,KGSL_IOC_TYPE,nr,sizeof(T))
#define KGSL_IOW(nr,T) IOC(1u,KGSL_IOC_TYPE,nr,sizeof(T))
struct kgsl_gpuobj_alloc { uint64_t size,flags,va_len,mmapsize; uint32_t id,metadata_len; uint64_t metadata; };
struct kgsl_gpuobj_free { uint64_t flags,priv; uint32_t id,event_type,len; };
#define IOCTL_KGSL_GPUOBJ_ALLOC KGSL_IOWR(0x45, struct kgsl_gpuobj_alloc)
#define IOCTL_KGSL_GPUOBJ_FREE KGSL_IOW(0x46, struct kgsl_gpuobj_free)
int main(void) {
    int fd = open("/dev/kgsl-3d0", O_RDWR);
    struct kgsl_gpuobj_alloc a = { .size = 4096, .flags = (3ULL<<26) };
    if (ioctl(fd, IOCTL_KGSL_GPUOBJ_ALLOC, &a) < 0) { printf("ALLOC_FAIL %d\n", errno); return 1; }
    printf("id=%u mmapsize=%llu\n", a.id, (unsigned long long)a.mmapsize);
    const uint64_t offs[] = { 0x0ULL, 0x1000ULL, 0x100000000ULL, 0x100001000ULL, 0x2000ULL };
    for (int j=0; j<5; j++) {
        void *p = mmap(NULL, 4096, PROT_READ|PROT_WRITE, MAP_SHARED, fd, (off_t)offs[j]);
        printf("off=%lld (0x%llx) -> %s errno=%d ptr=%p\n", (long long)offs[j],
               (unsigned long long)offs[j], p==MAP_FAILED?"FAIL":"OK", errno, p);
        if (p!=MAP_FAILED) munmap(p, 4096);
    }
    struct kgsl_gpuobj_free f = { .id = a.id };
    ioctl(fd, IOCTL_KGSL_GPUOBJ_FREE, &f);
    close(fd);
    return 0;
}
