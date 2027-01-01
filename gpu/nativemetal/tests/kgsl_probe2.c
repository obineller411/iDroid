// SPDX-License-Identifier: GPL-3.0-or-later
// Iterative KGSL parameter discovery on the live device (read-only / alloc+free).
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <unistd.h>

#define KGSL_IOC_TYPE 0x09
#define IOC(dir, ty, nr, size) \
    ((((dir) & 3u) << 30) | (((size) & 0x3fffu) << 16) | (((ty) & 0xffu) << 8) | ((nr) & 0xffu))
#define KGSL_IOWR(nr, T) IOC(3u, KGSL_IOC_TYPE, nr, sizeof(T))
#define KGSL_IOW(nr, T) IOC(1u, KGSL_IOC_TYPE, nr, sizeof(T))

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
struct kgsl_gpuobj_free { uint64_t flags, priv; uint32_t id, event_type, len; };
struct kgsl_cmdstream_readtimestamp_ctxtid { uint32_t context_id, type, timestamp; };

#define IOCTL_KGSL_DRAWCTXT_CREATE KGSL_IOWR(0x13, struct kgsl_drawctxt_create)
#define IOCTL_KGSL_CMDSTREAM_READTIMESTAMP_CTXTID \
    IOC(2u, KGSL_IOC_TYPE, 0x16, sizeof(struct kgsl_cmdstream_readtimestamp_ctxtid))
#define IOCTL_KGSL_GPUOBJ_ALLOC KGSL_IOWR(0x45, struct kgsl_gpuobj_alloc)
#define IOCTL_KGSL_GPUOBJ_FREE KGSL_IOW(0x46, struct kgsl_gpuobj_free)
#define IOCTL_KGSL_GPUOBJ_INFO KGSL_IOWR(0x47, struct kgsl_gpuobj_info)

int main(void) {
    int fd = open("/dev/kgsl-3d0", O_RDWR);
    if (fd < 0) { printf("OPEN_FAIL %d\n", errno); return 1; }

    static const uint32_t cflags[] = {
        0, 0x1, 0x2, 0x40, 0x40 | (1u << 20), 0x40 | (5u << 20),
        0x40 | (0x1Eu << 20), (1u << 20), (5u << 20), 0x80000000u
    };
    uint32_t good_ctxt = 0xffffffff;
    for (unsigned i = 0; i < sizeof(cflags)/sizeof(cflags[0]); i++) {
        struct kgsl_drawctxt_create c = { cflags[i], 0xffffffff };
        int rc = ioctl(fd, IOCTL_KGSL_DRAWCTXT_CREATE, &c);
        printf("CTXT flags=0x%08x -> rc=%d errno=%d id=%u\n", cflags[i], rc, errno, c.drawctxt_id);
        if (rc == 0 && good_ctxt == 0xffffffff) good_ctxt = c.drawctxt_id;
    }
    if (good_ctxt != 0xffffffff) {
        struct kgsl_cmdstream_readtimestamp_ctxtid ts = { good_ctxt, 2, 0 };
        int rc = ioctl(fd, IOCTL_KGSL_CMDSTREAM_READTIMESTAMP_CTXTID, &ts);
        printf("READTIMESTAMP ctxt=%u -> rc=%d errno=%d retired=%u\n",
               good_ctxt, rc, errno, ts.timestamp);
    }

    static const uint64_t aflags[] = {
        0, (1ULL << 26), (3ULL << 26),
        (1ULL << 26) | (1ULL << 28), (3ULL << 26) | (1ULL << 28),
        (1ULL << 26) | (1ULL << 31), (3ULL << 26) | (1ULL << 28) | (1ULL << 31)
    };
    for (unsigned i = 0; i < sizeof(aflags)/sizeof(aflags[0]); i++) {
        struct kgsl_gpuobj_alloc a = { .size = 4096, .flags = aflags[i] };
        const uint64_t offsets[] = {
            0,
            ((uint64_t)a.id) << 12,
            ((uint64_t)a.id) << 32,
            (((uint64_t)a.id) << 32) | 0x1000,
        };
        int rc = ioctl(fd, IOCTL_KGSL_GPUOBJ_ALLOC, &a);
        if (rc < 0) {
            printf("ALLOC flags=0x%llx -> FAIL errno=%d\n", (unsigned long long)aflags[i], errno);
            continue;
        }
        struct kgsl_gpuobj_info oi = { .id = a.id };
        int irc = ioctl(fd, IOCTL_KGSL_GPUOBJ_INFO, &oi);
        printf("ALLOC flags=0x%llx -> OK id=%u mmapsize=%llu info_rc=%d gpuaddr=0x%llx info_flags=0x%llx\n",
               (unsigned long long)aflags[i], a.id, (unsigned long long)a.mmapsize, irc,
               (unsigned long long)oi.gpuaddr, (unsigned long long)oi.flags);
        for (unsigned j = 0; j < sizeof(offsets)/sizeof(offsets[0]); j++) {
            void *p = mmap(NULL, a.mmapsize ? a.mmapsize : 4096, PROT_READ | PROT_WRITE,
                           MAP_SHARED, fd, (off_t)offsets[j]);
            if (p != MAP_FAILED) {
                printf("  MMAP off=0x%llx OK ptr=%p byte0=0x%02x\n",
                       (unsigned long long)offsets[j], p, *(volatile uint8_t *)p);
                munmap(p, a.mmapsize ? a.mmapsize : 4096);
                break;
            } else {
                printf("  MMAP off=0x%llx FAIL errno=%d\n", (unsigned long long)offsets[j], errno);
            }
        }
        struct kgsl_gpuobj_free fr = { .id = a.id };
        ioctl(fd, IOCTL_KGSL_GPUOBJ_FREE, &fr);
    }
    close(fd);
    return 0;
}
