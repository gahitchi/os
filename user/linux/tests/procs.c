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

/* 3b. A long command for a new program, as a shell gets a whole script
   with `bash -c` (milestone 8b, step 5k): one argument of 100 000 bytes
   and 300 environment entries, all in fresh memory. One argument over
   128 KiB is too big for Linux: E2BIG, and the program goes on. */
static void long_command(char *buf, long size)
{
    long big = 512 * 1024;
    char *m = (char *)sys6(NR_mmap, 0, big, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if ((long)m < 0 && (long)m > -4096) {
        rt_puts("exec long: no memory\n");
        return;
    }
    char **ev = (char **)m;
    char *text = m + 302 * 8;
    for (int i = 0; i < 300; i++) {
        ev[i] = text;
        text[0] = 'V';
        text[1] = (char)('0' + i / 100);
        text[2] = (char)('0' + i / 10 % 10);
        text[3] = (char)('0' + i % 10);
        rt_cat(text + 4, "=", "yes");
        text += 9;
    }
    ev[300] = "LANG=C.UTF-8";
    ev[301] = 0;
    char *arg = text;
    for (long i = 0; i < 200000; i++)
        arg[i] = 'x';
    arg[100000] = 0;

    int fds[2];
    int st = -1;
    sys2(NR_pipe2, (long)fds, 0);
    long pid = rt_fork();
    if (pid == 0) {
        rt_dup2(fds[1], 1);
        sys1(NR_close, fds[0]);
        sys1(NR_close, fds[1]);
        char *av[] = {"hello", "long", arg, 0};
        sys3(NR_execve, (long)"./hello", (long)av, (long)ev);
        rt_exit(127);
    }
    sys1(NR_close, fds[1]);
    long n = slurp(fds[0], buf, size - 1);
    buf[n] = 0;
    sys1(NR_close, fds[0]);
    rt_wait(pid, &st);
    rt_puts("exec long: ended with ");
    rt_putn((st >> 8) & 0xff);
    rt_puts("\n");
    /* Its lines about arguments and environment. */
    char *line = buf;
    for (long i = 0; i < n; i++) {
        if (buf[i] != '\n')
            continue;
        buf[i] = 0;
        if (rt_starts(line, "arguments: ") || rt_starts(line, "environment: ")) {
            rt_puts("exec long: ");
            rt_puts(line);
            rt_puts("\n");
        }
        line = buf + i + 1;
    }

    arg[100000] = 'x';
    arg[199999] = 0;
    char *av[] = {"hello", "long", arg, 0};
    long r = sys3(NR_execve, (long)"./hello", (long)av, (long)ev);
    rt_puts(r == -E2BIG ? "exec long: 200 000 bytes is too big: E2BIG\n"
                        : "exec long: 200 000 bytes: something else\n");
    sys2(NR_munmap, (long)m, big);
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
    long_command(buf, sizeof buf);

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
