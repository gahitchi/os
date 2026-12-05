/* SPDX-License-Identifier: GPL-3.0-only */
/*
 * signals: Linux signals in Alaya's Linux world (milestone 8b, step 2).
 * Handlers run and return with every register as it was, blocked signals
 * wait, a parent hears its child end, signals end processes, a waiting
 * read is interrupted, and an ignored SIGPIPE leaves only EPIPE.
 */
#include "../rt/rt.h"

#define SIGUSR1 10
#define SIGPIPE 13
#define SIGTERM 15

static volatile int usr1;
static volatile int chld;

static void on_usr1(int s)
{
    /* Use the vector registers, to see they come back. */
    volatile double x = s * 3.25;
    x = x * x + 1.0;
    usr1 += x > 0;
}

static void on_chld(int s)
{
    (void)s;
    chld++;
}

int main(int argc, char **argv)
{
    (void)argc;
    (void)argv;
    long me = sys0(NR_getpid_);
    int st = 0;

    /* 1. A handler runs and everything comes back. */
    rt_sigaction(SIGUSR1, on_usr1);
    volatile double d = 1.5;
    double kept = d * 2.0;
    long r = sys2(NR_kill, me, SIGUSR1);
    int same = kept == 3.0 && d * 2.0 == kept;
    rt_puts(usr1 == 1 && r == 0 && same ? "handler: ran once, and everything came back\n"
                                        : "handler: something went wrong\n");

    /* 2. Blocked, it waits; unblocked, it runs. */
    unsigned long set = 1ul << (SIGUSR1 - 1);
    sys6(NR_rt_sigprocmask, 0, (long)&set, 0, 8, 0, 0);
    sys2(NR_kill, me, SIGUSR1);
    int waited = usr1 == 1;
    sys6(NR_rt_sigprocmask, 1, (long)&set, 0, 8, 0, 0);
    rt_puts(waited && usr1 == 2 ? "blocked: it waited, then ran\n" : "blocked: it did not wait\n");

    /* 3. A parent hears its child end. */
    rt_sigaction(SIGCHLD, on_chld);
    long pid = rt_fork();
    if (pid == 0)
        rt_exit(5);
    long w = rt_wait(pid, &st);
    rt_puts(w == pid && ((st >> 8) & 0xff) == 5 && chld == 1 ? "sigchld: the parent heard\n"
                                                             : "sigchld: not heard\n");

    /* 4. SIGTERM ends a child waiting on a pipe. */
    int fds[2];
    sys2(NR_pipe2, (long)fds, 0);
    pid = rt_fork();
    if (pid == 0) {
        char c;
        sys3(NR_read, fds[0], (long)&c, 1);
        rt_exit(1);
    }
    sys2(NR_kill, pid, SIGTERM);
    rt_wait(pid, &st);
    rt_puts("sigterm: the child ended by signal ");
    rt_putn(st & 0x7f);
    rt_puts("\n");

    /* 5. SIGKILL ends a child that never asks for anything. */
    pid = rt_fork();
    if (pid == 0)
        for (;;)
            __asm__ volatile("" ::: "memory");
    rt_sleep_ms(20);
    sys2(NR_kill, pid, 9);
    rt_wait(pid, &st);
    rt_puts("sigkill: the busy child ended by signal ");
    rt_putn(st & 0x7f);
    rt_puts("\n");

    /* 6. A signal interrupts a read that waits. */
    pid = rt_fork();
    if (pid == 0) {
        sys1(NR_close, fds[0]);
        rt_sleep_ms(500);
        sys2(NR_kill, sys0(NR_getppid), SIGUSR1);
        rt_sleep_ms(500);
        rt_exit(0);
    }
    char c;
    int before = usr1;
    r = sys3(NR_read, fds[0], (long)&c, 1);
    rt_puts(r == -EINTR && usr1 == before + 1 ? "eintr: a waiting read was interrupted\n"
                                               : "eintr: the read was not interrupted\n");
    sys1(NR_close, fds[1]);
    rt_wait(pid, &st);

    /* 7. With SIGPIPE ignored, a write nobody reads says EPIPE. */
    rt_sigaction(SIGPIPE, SIG_IGN_);
    sys1(NR_close, fds[0]);
    sys2(NR_pipe2, (long)fds, 0);
    sys1(NR_close, fds[0]);
    r = sys3(NR_write, fds[1], (long)"x", 1);
    rt_puts(r == -EPIPE ? "sigpipe: ignored, the write said EPIPE\n" : "sigpipe: something else\n");
    return 0;
}
