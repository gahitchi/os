/* SPDX-License-Identifier: GPL-3.0-only */
/*
 * A tiny runtime for the Linux test programs (milestone 8b, step 1).
 *
 * These are ordinary Linux programs: static, no C library, talking to
 * the kernel with Linux's own system calls. The same file runs on a real
 * Linux machine and inside Alaya's Linux world, and the two outputs must
 * match (decision 166).
 */
#ifndef ALAYA_LINUX_RT_H
#define ALAYA_LINUX_RT_H

typedef unsigned long size_t;
typedef long ssize_t;
typedef unsigned long uintptr_t;

#if defined(__x86_64__)
enum {
    NR_read = 0, NR_write = 1, NR_close = 3, NR_mmap = 9, NR_munmap = 11,
    NR_brk = 12, NR_getpid = 39, NR_uname = 63, NR_arch_prctl = 158,
    NR_clock_gettime = 228, NR_exit_group = 231, NR_openat = 257,
    NR_pipe2 = 293, NR_dup3 = 292, NR_execve = 59, NR_wait4 = 61, NR_kill = 62,
    NR_getppid = 110, NR_gettid = 186, NR_futex = 202, NR_rt_sigaction = 13,
    NR_rt_sigprocmask = 14, NR_nanosleep = 35, NR_readlinkat = 267, NR_exit = 60,
    NR_clone = 56, NR_fstat = 5, NR_getpid_ = 39, NR_sched_yield = 24,
    NR_socket = 41, NR_connect = 42, NR_getdents64 = 217,
};
static inline long sys6(long n, long a, long b, long c, long d, long e, long f)
{
    register long r10 __asm__("r10") = d;
    register long r8 __asm__("r8") = e;
    register long r9 __asm__("r9") = f;
    long ret;
    __asm__ volatile("syscall"
                     : "=a"(ret)
                     : "a"(n), "D"(a), "S"(b), "d"(c), "r"(r10), "r"(r8), "r"(r9)
                     : "rcx", "r11", "memory");
    return ret;
}
#elif defined(__aarch64__)
enum {
    NR_read = 63, NR_write = 64, NR_close = 57, NR_mmap = 222, NR_munmap = 215,
    NR_brk = 214, NR_getpid = 172, NR_uname = 160, NR_clock_gettime = 113,
    NR_exit_group = 94, NR_openat = 56,
    NR_pipe2 = 59, NR_dup3 = 24, NR_execve = 221, NR_wait4 = 260, NR_kill = 129,
    NR_getppid = 173, NR_gettid = 178, NR_futex = 98, NR_rt_sigaction = 134,
    NR_rt_sigprocmask = 135, NR_nanosleep = 101, NR_readlinkat = 78, NR_exit = 93,
    NR_clone = 220, NR_fstat = 80, NR_getpid_ = 172, NR_sched_yield = 124,
    NR_socket = 198, NR_connect = 203, NR_getdents64 = 61,
};
static inline long sys6(long n, long a, long b, long c, long d, long e, long f)
{
    register long x8 __asm__("x8") = n;
    register long x0 __asm__("x0") = a;
    register long x1 __asm__("x1") = b;
    register long x2 __asm__("x2") = c;
    register long x3 __asm__("x3") = d;
    register long x4 __asm__("x4") = e;
    register long x5 __asm__("x5") = f;
    __asm__ volatile("svc #0"
                     : "+r"(x0)
                     : "r"(x8), "r"(x1), "r"(x2), "r"(x3), "r"(x4), "r"(x5)
                     : "memory");
    return x0;
}
#else
#error "no Linux runtime for this processor"
#endif

static inline long sys0(long n) { return sys6(n, 0, 0, 0, 0, 0, 0); }
static inline long sys1(long n, long a) { return sys6(n, a, 0, 0, 0, 0, 0); }
static inline long sys2(long n, long a, long b) { return sys6(n, a, b, 0, 0, 0, 0); }
static inline long sys3(long n, long a, long b, long c) { return sys6(n, a, b, c, 0, 0, 0); }

#define AT_FDCWD (-100)
#define O_RDONLY 0
#define O_WRONLY 1
#define O_CREAT 0100
#define O_TRUNC 01000
#define PROT_READ 1
#define PROT_WRITE 2
#define MAP_PRIVATE 2
#define MAP_ANONYMOUS 0x20
#define CLOCK_MONOTONIC 1
#define ENOSYS 38

struct timespec {
    long sec;
    long nsec;
};

struct utsname {
    char sysname[65], nodename[65], release[65], version[65], machine[65], domain[65];
};

#define O_CLOEXEC 02000000
#define SIGCHLD 17
#define WNOHANG 1
#define ECHILD 10
#define ENOENT 2
#define E2BIG 7
#define EINTR 4
#define EPIPE 32
#define FUTEX_WAIT_PRIVATE 128
#define FUTEX_WAKE_PRIVATE 129

struct ksigaction {
    void (*handler)(int);
    unsigned long flags;
    void (*restorer)(void);
    unsigned long mask;
};
#define SA_RESTORER 0x04000000
#define SIG_IGN_ ((void (*)(int))1)

/* Processes, the Linux way, on both processors (ARM has no fork call). */
long rt_fork(void);
long rt_wait(long pid, int *status);
long rt_dup2(int from, int to);
long rt_sleep_ms(long ms);
long rt_sigaction(int sig, void (*handler)(int));
/* Start a thread running fn(arg) on `stack` (clone with CLONE_THREAD). */
long rt_clone(unsigned long flags, void *stack, int *ptid, int *ctid, unsigned long tls,
              int (*fn)(void *), void *arg);
void rt_restore(void);
int rt_starts(const char *s, const char *prefix);
int rt_ends(const char *s, const char *suffix);

/* The program's main, called by the runtime's start. */
int main(int argc, char **argv);

size_t rt_strlen(const char *s);
void rt_puts(const char *s);
void rt_putn(long n);
int rt_streq(const char *a, const char *b);
void rt_cat(char *dst, const char *a, const char *b);
__attribute__((noreturn)) void rt_exit(int code);

#endif
