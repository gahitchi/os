/* SPDX-License-Identifier: GPL-3.0-only */
/* The Linux test programs' start and a few helpers (see rt.h). */
#include "rt.h"

void *memset(void *d, int c, size_t n)
{
    unsigned char *p = d;
    while (n--)
        *p++ = (unsigned char)c;
    return d;
}

void *memcpy(void *d, const void *s, size_t n)
{
    unsigned char *p = d;
    const unsigned char *q = s;
    while (n--)
        *p++ = *q++;
    return d;
}

size_t rt_strlen(const char *s)
{
    size_t n = 0;
    while (s[n])
        n++;
    return n;
}

void rt_puts(const char *s) { sys3(NR_write, 1, (long)s, (long)rt_strlen(s)); }

void rt_putn(long n)
{
    char b[24];
    int i = 23;
    int neg = n < 0;
    unsigned long u = neg ? -(unsigned long)n : (unsigned long)n;
    b[i] = 0;
    do {
        b[--i] = (char)('0' + u % 10);
        u /= 10;
    } while (u);
    if (neg)
        b[--i] = '-';
    rt_puts(b + i);
}

int rt_streq(const char *a, const char *b)
{
    while (*a && *a == *b)
        a++, b++;
    return *a == *b;
}

void rt_cat(char *dst, const char *a, const char *b)
{
    while (*a)
        *dst++ = *a++;
    while (*b)
        *dst++ = *b++;
    *dst = 0;
}

void rt_exit(int code)
{
    for (;;)
        sys1(NR_exit_group, code);
}

long rt_fork(void)
{
#if defined(__x86_64__)
    return sys0(57);
#else
    return sys6(NR_clone, SIGCHLD, 0, 0, 0, 0, 0);
#endif
}

long rt_wait(long pid, int *status) { return sys6(NR_wait4, pid, (long)status, 0, 0, 0, 0); }

long rt_dup2(int from, int to) { return sys3(NR_dup3, from, to, 0); }

long rt_sleep_ms(long ms)
{
    struct timespec t = {ms / 1000, (ms % 1000) * 1000000};
    return sys2(NR_nanosleep, (long)&t, 0);
}

long rt_sigaction(int sig, void (*handler)(int))
{
    struct ksigaction a = {handler, SA_RESTORER, rt_restore, 0};
    return sys6(NR_rt_sigaction, sig, (long)&a, 0, 8, 0, 0);
}

int rt_starts(const char *s, const char *prefix)
{
    while (*prefix)
        if (*s++ != *prefix++)
            return 0;
    return 1;
}

int rt_ends(const char *s, const char *suffix)
{
    size_t a = rt_strlen(s), b = rt_strlen(suffix);
    return a >= b && rt_streq(s + a - b, suffix);
}

#if defined(__x86_64__)
__asm__(".globl rt_restore\n"
        "rt_restore:\n"
        "  mov $15, %eax\n"
        "  syscall\n"
        "  hlt\n"
        /* rt_clone(flags, stack, ptid, ctid, tls, fn, arg on the stack) */
        ".globl rt_clone\n"
        "rt_clone:\n"
        "  and $-16, %rsi\n"
        "  sub $16, %rsi\n"
        "  mov 8(%rsp), %rax\n"
        "  mov %rax, 8(%rsi)\n"
        "  mov %r9, (%rsi)\n"
        "  mov %rcx, %r10\n"
        "  mov $56, %eax\n"
        "  syscall\n"
        "  test %eax, %eax\n"
        "  jnz 1f\n"
        "  xor %ebp, %ebp\n"
        "  pop %rax\n"
        "  pop %rdi\n"
        "  call *%rax\n"
        "  mov %eax, %edi\n"
        "  mov $60, %eax\n"
        "  syscall\n"
        "  hlt\n"
        "1:\n"
        "  ret\n");
#else
__asm__(".globl rt_restore\n"
        "rt_restore:\n"
        "  mov x8, #139\n"
        "  svc #0\n"
        "  brk #0\n"
        /* rt_clone(flags, stack, ptid, ctid, tls, fn, arg); ARM's clone
           takes the thread pointer before the child tid. */
        ".globl rt_clone\n"
        "rt_clone:\n"
        "  and x1, x1, #-16\n"
        "  stp x5, x6, [x1, #-16]!\n"
        "  mov x9, x3\n"
        "  mov x3, x4\n"
        "  mov x4, x9\n"
        "  mov x8, #220\n"
        "  svc #0\n"
        "  cbnz x0, 1f\n"
        "  ldp x1, x0, [sp], #16\n"
        "  mov x29, #0\n"
        "  blr x1\n"
        "  mov x8, #93\n"
        "  svc #0\n"
        "  brk #0\n"
        "1:\n"
        "  ret\n");
#endif

__attribute__((used)) void rt_start_c(long *sp)
{
    int argc = (int)sp[0];
    char **argv = (char **)(sp + 1);
    rt_exit(main(argc, argv));
}

#if defined(__x86_64__)
__asm__(".globl _start\n"
        "_start:\n"
        "  xor %rbp, %rbp\n"
        "  mov %rsp, %rdi\n"
        "  and $-16, %rsp\n"
        "  call rt_start_c\n"
        "  hlt\n");
#else
__asm__(".globl _start\n"
        "_start:\n"
        "  mov x29, #0\n"
        "  mov x30, #0\n"
        "  mov x0, sp\n"
        "  bl rt_start_c\n"
        "  brk #0\n");
#endif
