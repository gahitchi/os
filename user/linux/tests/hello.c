/* SPDX-License-Identifier: GPL-3.0-only */
/*
 * hello: the first Linux program in Alaya's Linux world (milestone 8b,
 * step 1). Prints only what is the same on any Linux machine, so its
 * output can be compared with a real Linux run (decision 166).
 */
#include "../rt/rt.h"

static int tls_word;

static int tls_works(void)
{
    static long block[4];
    block[0] = (long)block;
    block[1] = 0x4c696e7578; /* "Linux" */
#if defined(__x86_64__)
    if (sys2(NR_arch_prctl, 0x1002 /* ARCH_SET_FS */, (long)block) != 0)
        return 0;
    long v;
    __asm__ volatile("mov %%fs:8, %0" : "=r"(v));
#else
    __asm__ volatile("msr tpidr_el0, %0" ::"r"(block));
    long *p;
    __asm__ volatile("mrs %0, tpidr_el0" : "=r"(p));
    long v = p[1];
#endif
    tls_word = v == 0x4c696e7578;
    return tls_word;
}

int main(int argc, char **argv)
{
    rt_puts("hello from the Linux world\n");
    rt_puts("arguments: ");
    rt_putn(argc);
    for (int i = 1; i < argc; i++) {
        rt_puts(" ");
        /* A very long one (a whole script) is named by its size. */
        long len = (long)rt_strlen(argv[i]);
        if (len > 64) {
            rt_puts("<");
            rt_putn(len);
            rt_puts(" bytes>");
        } else {
            rt_puts(argv[i]);
        }
    }
    rt_puts("\n");
    char **env = argv + argc + 1;
    int lang = 0;
    for (; *env; env++)
        if (rt_streq(*env, "LANG=C.UTF-8"))
            lang = 1;
    rt_puts(lang ? "environment: LANG is C.UTF-8\n" : "environment: no LANG\n");
    if (argc > 1 && rt_streq(argv[1], "long")) {
        long n = 0;
        for (char **e = argv + argc + 1; *e; e++)
            n++;
        rt_puts("environment: ");
        rt_putn(n);
        rt_puts(" entries\n");
    }

    struct utsname u;
    if (sys1(NR_uname, (long)&u) == 0)
        rt_puts(rt_streq(u.sysname, "Linux") ? "uname: Linux\n" : "uname: not Linux\n");

    /* Memory the old way: move the break. */
    char *b0 = (char *)sys1(NR_brk, 0);
    char *b1 = (char *)sys1(NR_brk, (long)(b0 + 65536));
    if (b1 == b0 + 65536) {
        for (int i = 0; i < 65536; i += 4096)
            b0[i] = (char)i;
        rt_puts("brk: 64 KiB more\n");
    } else {
        rt_puts("brk: refused\n");
    }

    /* And the new way: anonymous pages. */
    char *m = (char *)sys6(NR_mmap, 0, 3 * 4096, PROT_READ | PROT_WRITE,
                           MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if ((long)m < 0 && (long)m > -4096) {
        rt_puts("mmap: refused\n");
    } else {
        int zero = 1;
        for (int i = 0; i < 3 * 4096; i++)
            zero &= m[i] == 0;
        m[0] = 1;
        m[3 * 4096 - 1] = 2;
        rt_puts(zero ? "mmap: 3 zeroed pages\n" : "mmap: pages not zeroed\n");
        rt_puts(sys2(NR_munmap, (long)m, 3 * 4096) == 0 ? "munmap: ok\n" : "munmap: refused\n");
    }

    struct timespec t1, t2;
    sys2(NR_clock_gettime, CLOCK_MONOTONIC, (long)&t1);
    for (volatile int i = 0; i < 100000; i++)
        ;
    sys2(NR_clock_gettime, CLOCK_MONOTONIC, (long)&t2);
    int later = t2.sec > t1.sec || (t2.sec == t1.sec && t2.nsec >= t1.nsec);
    rt_puts(later ? "clock: goes forward\n" : "clock: went back\n");

    rt_puts(sys0(NR_getpid) > 0 ? "pid: yes\n" : "pid: no\n");
    rt_puts(tls_works() ? "thread pointer: works\n" : "thread pointer: broken\n");

    /* "write": leave a file in the home folder (the rules screen's
     * checks, milestone 8b, step 5f: on a side copy it is kept only if
     * the person keeps the work). */
    if (argc > 1 && rt_streq(argv[1], "write")) {
        static const char text[] = "written by the test program\n";
        long fd = sys6(NR_openat, AT_FDCWD, (long)"/home/from-the-side.txt",
                       O_WRONLY | O_CREAT | O_TRUNC, 0644, 0, 0);
        long n = fd >= 0 ? sys3(NR_write, fd, (long)text, sizeof text - 1) : -1;
        if (fd >= 0)
            sys1(NR_close, fd);
        rt_puts(n == (long)(sizeof text - 1) ? "home: wrote a file\n" : "home: could not write\n");
    }
    /* "connect": reach the test internet's line server at 10.0.2.2, a
     * place not on the test publisher's list (milestone 8b, step 5g:
     * Alaya holds it and asks the person first). */
    if (argc > 1 && rt_streq(argv[1], "connect")) {
        static const unsigned char to[16] = {2, 0, 47001 >> 8, 47001 & 0xff, 10, 0, 2, 2};
        long s = sys6(NR_socket, 2 /* AF_INET */, 1 /* SOCK_STREAM */, 0, 0, 0, 0);
        long r = s >= 0 ? sys6(NR_connect, s, (long)to, sizeof to, 0, 0, 0) : s;
        if (r == 0) {
            char got[64];
            sys3(NR_write, s, (long)"hi\n", 3);
            long n = sys3(NR_read, s, (long)got, sizeof got);
            rt_puts(n > 0 ? "network: connected, it answered\n" : "network: connected, no answer\n");
        } else {
            rt_puts(r == -1 /* EPERM */ ? "network: not permitted\n" : "network: failed\n");
        }
        if (s >= 0)
            sys1(NR_close, s);
    }
    /* "private": read a private file of the person's in Linux home
     * (milestone 8b, step 5i; decision 64). On a side copy it is not
     * there for this program until the person hands it over; it waits
     * while Alaya asks. */
    if (argc > 1 && rt_streq(argv[1], "private")) {
        /* Not even its name shows in the folder (step 5l: also when it
         * works directly in Linux home). */
        static char ents[4096];
        int listed = 0;
        long d = sys6(NR_openat, AT_FDCWD, (long)"/home", O_RDONLY, 0, 0, 0);
        long got_n;
        while (d >= 0 && (got_n = sys3(NR_getdents64, d, (long)ents, sizeof ents)) > 0) {
            for (long at = 0; at < got_n;) {
                unsigned short reclen = *(unsigned short *)(ents + at + 16);
                if (rt_streq(ents + at + 19, "passport.txt"))
                    listed = 1;
                at += reclen;
            }
        }
        if (d >= 0)
            sys1(NR_close, d);
        if (argc > 2) {
            rt_puts("private: run ");
            rt_puts(argv[2]);
            rt_puts("\n");
        }
        rt_puts(listed ? "private: listed\n" : "private: not listed\n");
        char got[64];
        long fd = sys6(NR_openat, AT_FDCWD, (long)"/home/passport.txt", O_RDONLY, 0, 0, 0);
        long n = fd >= 0 ? sys3(NR_read, fd, (long)got, sizeof got - 1) : -1;
        if (fd >= 0)
            sys1(NR_close, fd);
        if (n > 0) {
            got[n] = 0;
            rt_puts("private: handed over: ");
            rt_puts(got);
            rt_puts("\n");
        } else {
            rt_puts(fd == -2 /* ENOENT */ ? "private: kept back\n" : "private: failed\n");
        }
    }
    rt_puts("goodbye\n");
    return 0;
}
