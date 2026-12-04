/* SPDX-License-Identifier: GPL-3.0-only */
/*
 * procs: Linux processes in Alaya's Linux world (milestone 8b, step 2).
 * A program copies itself (fork), waits for its children, talks to them
 * through pipes, starts another program in a child (execve) with its
 * output in a pipe, and reads /proc/self. Prints only what is the same
 * on any Linux machine, so its output can be compared with a real Linux
 * run (decision 166). It is run from the folder that also holds hello.
 */
#include "../rt/rt.h"

static void say_line(const char *a, long n, const char *b)
{
    rt_puts(a);
    rt_putn(n);
    rt_puts(b);
}

/* Everything from `fd` until its end, at most `max` bytes. */
static long slurp(int fd, char *buf, long max)
{
    long got = 0;
    for (;;) {
        long r = sys3(NR_read, fd, (long)buf + got, max - got);
        if (r <= 0)
            break;
        got += r;
    }
    return got;
}

int main(int argc, char **argv)
{
    (void)argc;
    (void)argv;
    int st = -1;

    /* 1. A copy of itself that ends with 7. */
    long pid = rt_fork();
    if (pid == 0)
        rt_exit(7);
    long w = rt_wait(pid, &st);
    rt_puts(w == pid && (st & 0x7f) == 0 ? "fork: the child ended" : "fork: lost the child");
    say_line(" with ", (st >> 8) & 0xff, "\n");

    /* 2. A pipe from a child to its parent. */
    int fds[2];
    sys2(NR_pipe2, (long)fds, 0);
    pid = rt_fork();
    if (pid == 0) {
        sys1(NR_close, fds[0]);
        sys3(NR_write, fds[1], (long)"through the pipe", 16);
        rt_exit(0);
    }
    sys1(NR_close, fds[1]);
    char buf[4096];
    long n = slurp(fds[0], buf, 100);
    buf[n] = 0;
    sys1(NR_close, fds[0]);
    rt_wait(pid, &st);
    rt_puts("pipe: ");
    rt_puts(buf);
    rt_puts("\n");

    /* 3. Another program in a child, its output into a pipe. */
    sys2(NR_pipe2, (long)fds, 0);
    pid = rt_fork();
    if (pid == 0) {
        rt_dup2(fds[1], 1);
        sys1(NR_close, fds[0]);
        sys1(NR_close, fds[1]);
        char *av[] = {"hello", "from", "procs", 0};
        char *ev[] = {"LANG=C.UTF-8", 0};
        sys3(NR_execve, (long)"./hello", (long)av, (long)ev);
        rt_exit(127);
    }
    sys1(NR_close, fds[1]);
    n = slurp(fds[0], buf, sizeof buf - 1);
    buf[n] = 0;
    sys1(NR_close, fds[0]);
    rt_wait(pid, &st);
    long lines = 0;
    for (long i = 0; i < n; i++)
        lines += buf[i] == '\n';
    for (long i = 0; i < n; i++)
        if (buf[i] == '\n') {
            buf[i] = 0;
            break;
        }
    say_line("exec: hello said ", lines, " lines through a pipe and ended with ");
    rt_putn((st >> 8) & 0xff);
    rt_puts("\nexec: its first line: ");
    rt_puts(buf);
    rt_puts("\n");
    /* hello's second line names its arguments. */
    char *second = buf + rt_strlen(buf) + 1;
    for (long i = 0; second + i < buf + n; i++)
        if (second[i] == '\n') {
            second[i] = 0;
            break;
        }
    rt_puts("exec: then: ");
    rt_puts(second);
    rt_puts("\n");

    /* 4. A child reads a file and passes what it read on. */
    sys2(NR_pipe2, (long)fds, 0);
    pid = rt_fork();
    if (pid == 0) {
        sys1(NR_close, fds[0]);
        long f = sys3(NR_openat, AT_FDCWD, (long)"./hello", O_RDONLY);
        char head[4] = {0};
        if (f >= 0)
            sys3(NR_read, f, (long)head, 4);
        sys3(NR_write, fds[1], (long)head, 4);
        rt_exit(0);
    }
    sys1(NR_close, fds[1]);
    n = slurp(fds[0], buf, 4);
    sys1(NR_close, fds[0]);
    rt_wait(pid, &st);
    rt_puts(n == 4 && buf[1] == 'E' && buf[2] == 'L' && buf[3] == 'F'
                ? "file: the child read a program file and passed on its start\n"
                : "file: nothing came\n");

    /* 5. /proc/self. */
    long me = sys0(NR_getpid_);
    long f = sys3(NR_openat, AT_FDCWD, (long)"/proc/self/stat", O_RDONLY);
    n = f >= 0 ? sys3(NR_read, f, (long)buf, 200) : 0;
    buf[n > 0 ? n : 0] = 0;
    sys1(NR_close, f);
    char want[40];
    {
        char num[24];
        int i = 23;
        long u = me;
        num[i] = 0;
        do {
            num[--i] = (char)('0' + u % 10);
            u /= 10;
        } while (u);
        rt_cat(want, num + i, " (procs) ");
    }
    rt_puts(rt_starts(buf, want) ? "proc: /proc/self/stat names me\n"
                                 : "proc: /proc/self/stat is someone else\n");
    n = sys6(NR_readlinkat, AT_FDCWD, (long)"/proc/self/exe", (long)buf, 200, 0, 0);
    buf[n > 0 ? n : 0] = 0;
    rt_puts(n > 0 && rt_ends(buf, "/procs") ? "proc: /proc/self/exe is me\n"
                                            : "proc: /proc/self/exe is not me\n");

    /* 6. What cannot be. */
    char *none[] = {"nothing", 0};
    long r = sys3(NR_execve, (long)"./nothing-here", (long)none, (long)none + 8);
    rt_puts(r == -ENOENT ? "exec: a missing program: ENOENT\n" : "exec: a missing program: something else\n");
    r = rt_wait(-1, &st);
    rt_puts(r == -ECHILD ? "wait: no children left: ECHILD\n" : "wait: a child too many\n");

    /* 7. A helper left behind: it closes its output and sleeps a little;
       in Alaya it ends with the job (decision 168). */
    pid = rt_fork();
    if (pid == 0) {
        sys1(NR_close, 0);
        sys1(NR_close, 1);
        sys1(NR_close, 2);
        rt_sleep_ms(3000);
        rt_exit(0);
    }
    rt_puts("goodbye, leaving a helper behind\n");
    return 0;
}
