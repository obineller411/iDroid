// SPDX-License-Identifier: GPL-3.0-or-later
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <sys/ioctl.h>
#include <unistd.h>
#define KGSL_IOC_TYPE 0x09
#define IOC(dir, ty, nr, size) ((((dir)&3u)<<30)|(((size)&0x3fffu)<<16)|(((ty)&0xffu)<<8)|((nr)&0xffu))
#define KGSL_IOWR(nr,T) IOC(3u,KGSL_IOC_TYPE,nr,sizeof(T))
#define KGSL_IOW(nr,T) IOC(1u,KGSL_IOC_TYPE,nr,sizeof(T))
struct kgsl_drawctxt_create { uint32_t flags, drawctxt_id; };
struct kgsl_drawctxt_destroy { uint32_t drawctxt_id; };
struct kgsl_cmdstream_readtimestamp_ctxtid { uint32_t context_id, type, timestamp; };
struct kgsl_device_waittimestamp_ctxtid { uint32_t context_id, timestamp, timeout; };
#define IOCTL_KGSL_DRAWCTXT_CREATE KGSL_IOWR(0x13, struct kgsl_drawctxt_create)
#define IOCTL_KGSL_DRAWCTXT_DESTROY KGSL_IOW(0x14, struct kgsl_drawctxt_destroy)
#define IOCTL_KGSL_CMDSTREAM_READTIMESTAMP_CTXTID KGSL_IOWR(0x16, struct kgsl_cmdstream_readtimestamp_ctxtid)
#define IOCTL_KGSL_DEVICE_WAITTIMESTAMP_CTXTID KGSL_IOW(0x07, struct kgsl_device_waittimestamp_ctxtid)
int main(void) {
    int fd = open("/dev/kgsl-3d0", O_RDWR);
    uint32_t flags = 0x10 | 0x02 | 0x40 | (5u << 20); // PREAMBLE | NO_GMEM_ALLOC | PER_CONTEXT_TS | TYPE_VK
    struct kgsl_drawctxt_create c = { flags, 0xffffffff };
    int rc = ioctl(fd, IOCTL_KGSL_DRAWCTXT_CREATE, &c);
    printf("CTXT flags=0x%08x -> rc=%d errno=%d id=%u\n", flags, rc, errno, c.drawctxt_id);
    if (rc == 0) {
        struct kgsl_cmdstream_readtimestamp_ctxtid ts = { c.drawctxt_id, 2, 0 };
        rc = ioctl(fd, IOCTL_KGSL_CMDSTREAM_READTIMESTAMP_CTXTID, &ts);
        printf("READTIMESTAMP -> rc=%d errno=%d retired=%u\n", rc, errno, ts.timestamp);
        struct kgsl_device_waittimestamp_ctxtid w = { c.drawctxt_id, 0, 100 };
        rc = ioctl(fd, IOCTL_KGSL_DEVICE_WAITTIMESTAMP_CTXTID, &w);
        printf("WAITTIMESTAMP(0) -> rc=%d errno=%d\n", rc, errno);
        struct kgsl_drawctxt_destroy d = { c.drawctxt_id };
        rc = ioctl(fd, IOCTL_KGSL_DRAWCTXT_DESTROY, &d);
        printf("DESTROY -> rc=%d errno=%d\n", rc, errno);
    }
    close(fd);
    return 0;
}
