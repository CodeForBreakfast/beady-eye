// Counts the memory a program has asked malloc for and not given back, by the
// thread that asked, and keeps the count as it stood at its highest.
//
//   gcc -O2 -shared -fPIC who-allocates.c -o who-allocates.so
//   LD_PRELOAD=./who-allocates.so WHO_ALLOCATES=counts <executable>
//
// `counts` is a file it writes as it goes, so that a program that is killed
// still leaves it. held.py reads it. Sizes are what malloc set aside for each
// block, which is a little more than was asked for.
//
// With LARGE_BLOCKS=log as well, `log` gets a line for each block of 256 KiB or
// more as it comes and goes: + or -, the thread, the size, what was live just
// before, and the calls that led there. large-blocks.py reads that.
#define _GNU_SOURCE
#include <dlfcn.h>
#include <execinfo.h>
#include <fcntl.h>
#include <malloc.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/syscall.h>
#include <unistd.h>

enum { THREADS = 256, BLOCKS = 1 << 23, LARGE = 1 << 18, CALLS = 16 };

struct counts {
    int64_t threads, live, peak;
    struct { int64_t id, live, at_peak, total; } by[THREADS];
};

static struct counts *counts;
static struct { uintptr_t block; uint32_t size; int32_t thread; } *blocks;
static pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER;
static int large_blocks = -1;
static __thread int me = -1, logging;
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
    const char *log = getenv("LARGE_BLOCKS");
    if (log && (large_blocks = open(log, O_WRONLY | O_CREAT | O_TRUNC | O_APPEND | O_CLOEXEC, 0600)) < 0) _exit(126);
    int fd = open(path, O_RDWR | O_CREAT | O_TRUNC, 0600);
    if (fd < 0 || ftruncate(fd, sizeof *counts)) _exit(126);
    blocks = mmap(0, BLOCKS * sizeof *blocks, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS | MAP_NORESERVE, -1, 0);
    counts = mmap(0, sizeof *counts, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    if (blocks == MAP_FAILED || counts == MAP_FAILED) _exit(126);
    close(fd);
}

static void log_large(char what, size_t size) {
    if (large_blocks < 0 || size < LARGE || logging) return;
    // backtrace may itself ask for memory.
    logging = 1;
    void *calls[CALLS];
    char line[4096];
    int found = backtrace(calls, CALLS), used = snprintf(line, sizeof line, "%c %ld %zu %ld", what,
                                                       (long)syscall(SYS_gettid), size, (long)counts->live);
    for (int i = 0; i < found; i++) {
        Dl_info in;
        if (dladdr(calls[i], &in) && used < (int)sizeof line - 300)
            used += snprintf(line + used, 300, " %s+%lx", in.dli_fname, (long)((char *)calls[i] - (char *)in.dli_fbase));
    }
    line[used++] = '\n';
    if (write(large_blocks, line, used) != used) _exit(126);
    logging = 0;
}

static size_t slot(uintptr_t block) { return (block >> 4) * 0x9E3779B97F4A7C15u >> 41; }

static void took(void *p) {
    if (!p || !counts) return;
    uint32_t size = malloc_usable_size(p);
    log_large('+', size);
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
    if (counts->live > counts->peak) {
        counts->peak = counts->live;
        for (int i = 0; i < counts->threads; i++) counts->by[i].at_peak = counts->by[i].live;
    }
    pthread_mutex_unlock(&lock);
}

// 0 is a slot never used, and 1 one whose block has gone.
static void gave(void *p) {
    if (!p || !counts) return;
    log_large('-', malloc_usable_size(p));
    pthread_mutex_lock(&lock);
    size_t at = slot((uintptr_t)p);
    while (blocks[at].block && blocks[at].block != (uintptr_t)p) at = (at + 1) % BLOCKS;
    if (blocks[at].block) {
        counts->by[blocks[at].thread].live -= blocks[at].size, counts->live -= blocks[at].size;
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
