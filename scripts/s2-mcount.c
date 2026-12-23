#define _GNU_SOURCE
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>

/*
 * s2-cost.py's allocation counter: an LD_PRELOAD shim that counts the four
 * allocator entry points and writes them to MCOUNT_OUT from a destructor.
 * It only observes the measured process; nothing here is linked into qjs.
 */
extern void *__libc_malloc(size_t);
extern void *__libc_calloc(size_t, size_t);
extern void *__libc_realloc(void *, size_t);
extern void __libc_free(void *);

static _Atomic unsigned long long n_malloc, n_calloc, n_realloc, n_free;

void *malloc(size_t n) {
    atomic_fetch_add_explicit(&n_malloc, 1, memory_order_relaxed);
    return __libc_malloc(n);
}

void *calloc(size_t n, size_t s) {
    atomic_fetch_add_explicit(&n_calloc, 1, memory_order_relaxed);
    return __libc_calloc(n, s);
}

void *realloc(void *p, size_t n) {
    atomic_fetch_add_explicit(&n_realloc, 1, memory_order_relaxed);
    return __libc_realloc(p, n);
}

void free(void *p) {
    atomic_fetch_add_explicit(&n_free, 1, memory_order_relaxed);
    __libc_free(p);
}

__attribute__((destructor)) static void report(void) {
    const char *path = getenv("MCOUNT_OUT");
    if (!path) return;
    FILE *f = fopen(path, "w");
    if (!f) return;
    fprintf(f, "malloc %llu\ncalloc %llu\nrealloc %llu\nfree %llu\n",
            (unsigned long long)n_malloc, (unsigned long long)n_calloc,
            (unsigned long long)n_realloc, (unsigned long long)n_free);
    fclose(f);
}
