// SPDX-License-Identifier: GPL-3.0-or-later
#include <dlfcn.h>
#include <stdint.h>
#include <stdio.h>
#include "nm_idroid_bridge.h"
int main(int argc, char **argv) {
    const char *so = argc > 1 ? argv[1] : "/data/local/tmp/libnativemetal.so";
    void *h = dlopen(so, RTLD_NOW);
    if (!h) { printf("DLOPEN_FAIL %s\n", dlerror()); return 1; }
    NmIdroidDevice *(*open_d)(const char*) = dlsym(h, "nm_idroid_open");
    void (*close_d)(NmIdroidDevice*) = dlsym(h, "nm_idroid_close");
    const char *(*probe)(const NmIdroidDevice*) = dlsym(h, "nm_idroid_probe_json");
    const char *(*err)(void) = dlsym(h, "nm_idroid_take_error");
    int (*submit)(NmIdroidDevice*, const uint32_t*, uint32_t, NmIdroidSubmitResult*) = dlsym(h, "nm_idroid_submit_pm4");
    int (*wait_f)(NmIdroidDevice*, uint64_t, uint64_t) = dlsym(h, "nm_idroid_wait_fence");
    NmIdroidDevice *d = open_d(NULL);
    if (!d) { printf("OPEN_FAIL %s\n", err()); return 1; }
    printf("PROBE %s\n", probe(d));
    uint32_t nop[2] = { 0x70100000u, 0x70100000u };
    NmIdroidSubmitResult r = {0};
    int rc = submit(d, nop, 2, &r);
    printf("SUBMIT rc=%d fence=%llu ctx=%u segs=%u err=%s\n", rc,
           (unsigned long long)r.fence_value, r.context_id, r.segment_count,
           rc ? err() : "none");
    if (rc == 0) {
        int w = wait_f(d, r.fence_value, 1000000000ULL);
        printf("WAIT rc=%d err=%s\n", w, w ? err() : "none");
    }
    close_d(d);
    dlclose(h);
    return 0;
}
