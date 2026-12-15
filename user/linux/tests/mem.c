/* SPDX-License-Identifier: GPL-3.0-only */
/*
 * mem: memory as big programs use it (milestone 8b, step 5a). A
 * JavaScript engine reserves gigabytes it may never touch and opens
 * what it uses; this program does the same, reads into memory it never
 * touched, checks that untouchable memory really is, that memory given
 * back reads as zeros, and that unmapped memory is gone. Linked with
 * musl; it must print the same on Linux and in Alaya.
 */
#include <errno.h>
#include <signal.h>
#include <stdio.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/wait.h>
#include <unistd.h>

#define GiB (1024UL * 1024 * 1024)

/* Touch `p` in a child: how the child ended. */
static const char *touch_in_child(volatile char *p)
{
    pid_t c = fork();
    if (c == 0) {
        *p = 1;
        _exit(0);
    }
    int st = 0;
    waitpid(c, &st, 0);
    if (WIFSIGNALED(st) && WTERMSIG(st) == SIGSEGV)
        return "stopped (segmentation fault)";
    return WIFEXITED(st) ? "allowed" : "something else";
}

/* A heap "cage" as Claude Code's engine makes one (step 5k): it tries
   addresses of its own choosing for 32 GiB, gives each back when it
   lands elsewhere, then reserves 32 GiB more than it needs and gives
   back all but a piece that starts on a 32 GiB boundary. */
static void cage(void)
{
    const int flags = MAP_PRIVATE | MAP_ANONYMOUS | MAP_NORESERVE;
    int given = 0;
    for (int i = 0; i < 20; i++) {
        char *want = (char *)((unsigned long)(3 + i) * 32 * GiB);
        char *got = mmap(want, 32 * GiB, PROT_NONE, flags, -1, 0);
        if (got == MAP_FAILED) {
            printf("cage: try %d failed\n", i);
            return;
        }
        given += got == want;
        munmap(got, 32 * GiB);
    }
    printf("cage: 20 tries of 32 GiB, given back each time; a free address named is given: %s\n",
           given > 0 ? "yes" : "no");
    char *big = mmap(0, 32 * GiB + 16 * 1024 * 1024 + 32 * GiB, PROT_NONE, flags, -1, 0);
    if (big == MAP_FAILED) {
        printf("cage: 64 GiB failed\n");
        return;
    }
    unsigned long start = ((unsigned long)big + 32 * GiB - 1) & ~(32 * GiB - 1);
    unsigned long end = start + 32 * GiB + 16 * 1024 * 1024;
    unsigned long top = (unsigned long)big + 64 * GiB + 16 * 1024 * 1024;
    if (start > (unsigned long)big)
        munmap(big, start - (unsigned long)big);
    if (top > end)
        munmap((char *)end, top - end);
    char *c = (char *)start;
    int ok = mprotect(c + 31 * GiB, 65536, PROT_READ | PROT_WRITE) == 0;
    if (ok)
        memset(c + 31 * GiB, 7, 65536);
    printf("cage: a piece on a 32 GiB boundary, opened and written: %s\n",
           ok && c[31 * GiB + 65535] == 7 ? "yes" : "no");
    void *again = mmap(c, 4096, PROT_READ, flags | MAP_FIXED_NOREPLACE, -1, 0);
    printf("cage: asking for a taken place without replacing: %s\n",
           again == MAP_FAILED && errno == EEXIST ? "EEXIST" : "something else");
    munmap(c, end - start);
}

/* Is the lowest memory free? Claude Code's engine asks so before it runs
   its compiled code (step 5k): every answer is ENOMEM. And which pages
   of fresh memory have been touched. */
static void lowest(void)
{
    unsigned char v[4] = {9, 9, 9, 9};
    int a = madvise(0, 65536, MADV_DONTNEED) == -1 && errno == ENOMEM;
    int b = msync(0, 65536, MS_ASYNC) == -1 && errno == ENOMEM;
    int c = mincore(0, 65536, v) == -1 && errno == ENOMEM;
    printf("lowest pages: madvise %s, msync %s, mincore %s\n", a ? "ENOMEM" : "no", b ? "ENOMEM" : "no",
           c ? "ENOMEM" : "no");
    char *m = mmap(0, 3 * 4096, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    m[4096] = 1;
    int r = mincore(m, 3 * 4096, v);
    printf("touched pages: %d %d %d (%s)\n", v[0], v[1], v[2], r == 0 ? "ok" : "failed");
    munmap(m, 3 * 4096);
}

int main(void)
{
    /* Reserve 8 GiB, untouchable, then open three small parts. */
    char *r = mmap(0, 8 * GiB, PROT_NONE, MAP_PRIVATE | MAP_ANONYMOUS | MAP_NORESERVE, -1, 0);
    if (r == MAP_FAILED) {
        printf("reserving 8 GiB failed\n");
        return 1;
    }
    printf("reserved 8 GiB\n");
    size_t at[3] = {0, 4 * GiB, 8 * GiB - 65536};
    unsigned long sum = 0;
    for (int i = 0; i < 3; i++) {
        if (mprotect(r + at[i], 65536, PROT_READ | PROT_WRITE)) {
            printf("opening part %d failed\n", i);
            return 1;
        }
        memset(r + at[i], i + 1, 65536);
        for (size_t k = 0; k < 65536; k += 4096)
            sum += (unsigned char)r[at[i] + k];
    }
    printf("three parts opened and written: %lu\n", sum);
    printf("touching the rest: %s\n", touch_in_child(r + 2 * GiB));

    /* A big buffer, read into without touching it first. */
    char *b = mmap(0, 1 * GiB, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    int fds[2];
    pipe(fds);
    write(fds[1], "read into fresh memory\n", 23);
    ssize_t k = read(fds[0], b + 512 * 1024 * 1024 - 5, 100);
    printf("%zd bytes: %.*s", k, (int)k, b + 512 * 1024 * 1024 - 5);
    unsigned long z = 0;
    for (size_t off = 32 * 1024 * 1024; off < 1 * GiB; off += 64 * 1024 * 1024)
        z += (unsigned char)b[off];
    printf("untouched pages read as zeros: %s\n", z == 0 ? "yes" : "no");

    /* Given back: zeros again. */
    memset(b, 'x', 8192);
    madvise(b, 8192, MADV_DONTNEED);
    printf("after giving it back: %s\n", b[0] == 0 && b[4096] == 0 ? "zeros" : "old bytes");

    /* Spread out: one page in each of 400 places 2 MiB apart, so its
       page tables outgrow what a process starts with (step 5e). */
    unsigned long spread = 0, want = 0;
    for (size_t i = 0; i < 400; i++) {
        b[i * 2 * 1024 * 1024 + 4096] = (char)(i + 1);
        want += (unsigned char)(i + 1);
    }
    for (size_t i = 0; i < 400; i++)
        spread += (unsigned char)b[i * 2 * 1024 * 1024 + 4096];
    printf("400 pages 2 MiB apart: %s\n", spread == want ? "all kept" : "lost");

    /* Closed again, and unmapped. */
    mprotect(r, 65536, PROT_NONE);
    printf("closing a part again: %s\n", touch_in_child(r));
    munmap(b, 1 * GiB);
    printf("touching unmapped memory: %s\n", touch_in_child(b));
    cage();
    lowest();
    return 0;
}
