/* SPDX-License-Identifier: GPL-3.0-only */
/*
 * threads: Linux threads in Alaya's Linux world (milestone 8b, step 2).
 * Three threads share the program's memory and count together under a
 * lock built on futexes; the program waits for each to end through the
 * child-tid futex, as C libraries do.
 */
#include "../rt/rt.h"

#define THREADS 3
#define ROUNDS 2000

static int lock;
static int waiters;
static long counter;
static int tids[THREADS];
static long own_ids;
static char stacks[THREADS][16384] __attribute__((aligned(16)));

static void take(void)
{
    while (__atomic_exchange_n(&lock, 1, __ATOMIC_ACQUIRE)) {
        __atomic_add_fetch(&waiters, 1, __ATOMIC_RELAXED);
        sys6(NR_futex, (long)&lock, FUTEX_WAIT_PRIVATE, 1, 0, 0, 0);
        __atomic_sub_fetch(&waiters, 1, __ATOMIC_RELAXED);
    }
}

static void give(void)
{
    __atomic_store_n(&lock, 0, __ATOMIC_RELEASE);
    if (__atomic_load_n(&waiters, __ATOMIC_RELAXED))
        sys6(NR_futex, (long)&lock, FUTEX_WAKE_PRIVATE, 1, 0, 0, 0);
}

static int worker(void *arg)
{
    (void)arg;
    if (sys0(NR_gettid) != sys0(NR_getpid_))
        __atomic_add_fetch(&own_ids, 1, __ATOMIC_RELAXED);
    for (int i = 0; i < ROUNDS; i++) {
        take();
        long c = counter;
        if ((i & 63) == 0)
            sys0(NR_sched_yield);
        counter = c + 1;
        give();
    }
    return 0;
}

int main(int argc, char **argv)
{
    (void)argc;
    (void)argv;
    /* CLONE_VM | FS | FILES | SIGHAND | THREAD | SYSVSEM | PARENT_SETTID |
       CHILD_CLEARTID */
    unsigned long flags = 0x100 | 0x200 | 0x400 | 0x800 | 0x10000 | 0x40000 | 0x100000 | 0x200000;
    int started = 0;
    for (int i = 0; i < THREADS; i++) {
        long r = rt_clone(flags, stacks[i] + sizeof stacks[i], &tids[i], &tids[i], 0, worker, 0);
        if (r > 0)
            started++;
    }
    rt_puts("threads: started ");
    rt_putn(started);
    rt_puts("\n");
    for (int i = 0; i < THREADS; i++) {
        for (;;) {
            int v = __atomic_load_n(&tids[i], __ATOMIC_ACQUIRE);
            if (v == 0)
                break;
            /* The kernel's wake at a thread's end is a shared one. */
            sys6(NR_futex, (long)&tids[i], 0 /* FUTEX_WAIT */, v, 0, 0, 0);
        }
    }
    rt_puts("threads: all ended, counted to ");
    rt_putn(counter);
    rt_puts("\nthreads: each had its own id: ");
    rt_puts(own_ids == THREADS ? "yes\n" : "no\n");
    return 0;
}
