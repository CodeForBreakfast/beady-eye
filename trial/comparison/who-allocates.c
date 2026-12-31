// Counts the memory a program has asked malloc for and not given back, by the
// thread that asked, and keeps the count as it stood at its highest, with every
// block of 256 KiB or more there was then.
//
//   gcc -O2 -shared -fPIC who-allocates.c -o who-allocates.so
//   LD_PRELOAD=./who-allocates.so WHO_ALLOCATES=counts <executable>
//
// `counts` is a file it writes as it goes, so that a program that is killed
// still leaves it. held.py's `threads` reads it. Sizes are what malloc set
// aside for each block, which is a little more than was asked for.
#define _GNU_SOURCE
#include <dlfcn.h>
#include <fcntl.h>
#include <malloc.h>
#include <pthread.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/syscall.h>
#include <unistd.h>

enum { THREADS = 256, BLOCKS = 1 << 23, BIG = 1 << 18, BIGS = 512 };

struct counts {
    int64_t threads, live, peak;
    struct { int64_t id, live, at_peak, total; } by[THREADS];
    struct { int64_t size, thread; } big[BIGS], big_at_peak[BIGS];
};

static struct counts *counts;
static struct { uintptr_t block; uint32_t size; int32_t thread; } *blocks;
static pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER;
static __thread int me = -1;
static void *(*real_malloc)(size_t), *(*real_calloc)(size_t, size_t), *(*real_realloc)(void *, size_t);
static void (*real_free)(void *);

// dlsym may itself ask for memory before there is a real malloc to give it.
static char early[1 << 16];
static size_t early_used;
static int is_early(void *p) { return (char *)p >= early && (char *)p < early + sizeof early; }

__attribute__((constructor)) static void start(void) {
    if (!real_malloc) {
        real_calloc = dlsym(RTLD_NEXT, "calloc");
        real_realloc = dlsym(RTLD_NEXT, "realloc");
        real_free = dlsym(RTLD_NEXT, "free");
        real_malloc = dlsym(RTLD_NEXT, "malloc");
    }
    const char *path = getenv("WHO_ALLOCATES");
    if (counts || !path) return;
    // The commands it runs are not counted.
    unsetenv("LD_PRELOAD");
    int fd = open(path, O_RDWR | O_CREAT | O_TRUNC, 0600);
    if (fd < 0 || ftruncate(fd, sizeof *counts)) _exit(126);
    blocks = mmap(0, BLOCKS * sizeof *blocks, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS | MAP_NORESERVE, -1, 0);
    counts = mmap(0, sizeof *counts, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    if (blocks == MAP_FAILED || counts == MAP_FAILED) _exit(126);
    close(fd);
}

static void big(int64_t size, int64_t with, int64_t thread) {
    if (size < BIG && with < BIG) return;
    for (int i = 0; i < BIGS; i++)
        if (counts->big[i].size == size && (!size || counts->big[i].thread == thread)) {
            counts->big[i].size = with, counts->big[i].thread = thread;
            return;
        }
    _exit(126);
}

static size_t slot(uintptr_t block) { return (block >> 4) * 0x9E3779B97F4A7C15u >> 41; }

static void took(void *p) {
    if (!p || !counts) return;
    uint32_t size = malloc_usable_size(p);
    pthread_mutex_lock(&lock);
    if (me < 0) {
        if (counts->threads == THREADS) _exit(126);
        me = counts->threads++;
        counts->by[me].id = syscall(SYS_gettid);
    }
    size_t at = slot((uintptr_t)p);
    while (blocks[at].block > 1) at = (at + 1) % BLOCKS;
    blocks[at].block = (uintptr_t)p, blocks[at].size = size, blocks[at].thread = me;
    counts->by[me].live += size, counts->by[me].total += size, counts->live += size;
    big(0, size, me);
    if (counts->live > counts->peak) {
        counts->peak = counts->live;
        for (int i = 0; i < counts->threads; i++) counts->by[i].at_peak = counts->by[i].live;
        memcpy(counts->big_at_peak, counts->big, sizeof counts->big);
    }
    pthread_mutex_unlock(&lock);
}

// 0 is a slot never used, and 1 one whose block has gone.
static void gave(void *p) {
    if (!p || !counts) return;
    pthread_mutex_lock(&lock);
    size_t at = slot((uintptr_t)p);
    while (blocks[at].block && blocks[at].block != (uintptr_t)p) at = (at + 1) % BLOCKS;
    if (blocks[at].block) {
        counts->by[blocks[at].thread].live -= blocks[at].size, counts->live -= blocks[at].size;
        big(blocks[at].size, 0, blocks[at].thread);
        blocks[at].block = 1;
    }
    pthread_mutex_unlock(&lock);
}

void *malloc(size_t size) {
    if (!real_malloc) start();
    if (!real_malloc) {
        void *p = early + early_used;
        early_used += (size + 15) & ~(size_t)15;
        return early_used <= sizeof early ? p : 0;
    }
    void *p = real_malloc(size);
    took(p);
    return p;
}

void *calloc(size_t count, size_t size) {
    if (!real_malloc) return malloc(count * size);
    void *p = real_calloc(count, size);
    took(p);
    return p;
}

void *realloc(void *old, size_t size) {
    if (is_early(old)) {
        void *p = malloc(size);
        if (p) memcpy(p, old, size);
        return p;
    }
    if (!real_malloc) start();
    gave(old);
    void *p = real_realloc(old, size);
    took(p ? p : old);
    return p;
}

void free(void *p) {
    if (!p || is_early(p)) return;
    gave(p);
    real_free(p);
}
