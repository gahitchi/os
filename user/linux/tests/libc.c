/* SPDX-License-Identifier: GPL-3.0-only */
/*
 * libc: a Linux program built on a real C library (milestone 8b, step
 * 2b). It is linked with musl, built from source by `cargo xtask musl`,
 * and uses the C library the way everyday programs do: formatted
 * printing, memory, sorting, number parsing, files, threads, the clock,
 * the environment and exit handlers. Like the other tests, it prints only
 * what is the same on any Linux machine (decision 166).
 */
#include <errno.h>
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

#define THREADS 3
#define ROUNDS 5000

static pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER;
static long counter;

static void *worker(void *arg)
{
    long mine = 0;
    for (int i = 0; i < ROUNDS; i++) {
        pthread_mutex_lock(&lock);
        counter++;
        pthread_mutex_unlock(&lock);
        mine++;
    }
    return (void *)(mine + (long)arg);
}

static int by_value(const void *a, const void *b)
{
    int x = *(const int *)a, y = *(const int *)b;
    return (x > y) - (x < y);
}

static void goodbye(void)
{
    printf("atexit: ran\n");
}

int main(int argc, char **argv)
{
    atexit(goodbye);
    printf("hello from a real C library\n");
    printf("arguments: %d", argc);
    for (int i = 1; i < argc; i++)
        printf(" %s", argv[i]);
    printf("\n");
    const char *lang = getenv("LANG");
    printf("environment: LANG is %s\n", lang ? lang : "(none)");

    /* Formatted printing. */
    printf("printf: %d %05d %x %o %c %s %-4s|\n", -42, 42, 0xbeef, 8, 'A', "text", "ab");
    printf("numbers: %.3f %e %g %.2f\n", 3.14159265, 12345.678, 0.0001, -2.5);
    char buf[64];
    int n = snprintf(buf, sizeof buf, "%s-%d-%.1f", "alaya", 2027, 1.25);
    printf("snprintf: %s (%d)\n", buf, n);

    /* Parsing numbers. */
    char *end;
    double d = strtod("2.5e3xyz", &end);
    long l = strtol("-0x1f", NULL, 16);
    printf("strtod: %.1f, rest %s; strtol: %ld; atoi: %d\n", d, end, l, atoi("  77"));

    /* Memory: many blocks of many sizes, then one large one. */
    enum { BLOCKS = 300 };
    static unsigned char *blocks[BLOCKS];
    int good = 1;
    for (int i = 0; i < BLOCKS; i++) {
        size_t size = 1 + (size_t)(i * 37 % 700);
        blocks[i] = malloc(size);
        if (!blocks[i]) {
            good = 0;
            break;
        }
        memset(blocks[i], i & 0xff, size);
    }
    for (int i = 0; good && i < BLOCKS; i++) {
        size_t size = 1 + (size_t)(i * 37 % 700);
        for (size_t j = 0; j < size; j++)
            good &= blocks[i][j] == (i & 0xff);
    }
    for (int i = 0; i < BLOCKS; i += 2)
        free(blocks[i]);
    for (int i = 1; good && i < BLOCKS; i += 2) {
        blocks[i] = realloc(blocks[i], 900);
        good &= blocks[i] != NULL && blocks[i][0] == (i & 0xff);
    }
    for (int i = 1; i < BLOCKS; i += 2)
        free(blocks[i]);
    char *big = calloc(256, 1024);
    good &= big != NULL && big[0] == 0 && big[256 * 1024 - 1] == 0;
    free(big);
    printf("malloc: %s\n", good ? "300 blocks, realloc and 256 KiB, all intact" : "broken");

    /* Sorting and searching. */
    static int values[1000];
    unsigned seed = 12345;
    for (int i = 0; i < 1000; i++) {
        seed = seed * 1103515245 + 12345;
        values[i] = (int)(seed >> 8) % 100000;
    }
    qsort(values, 1000, sizeof values[0], by_value);
    int sorted = 1;
    for (int i = 1; i < 1000; i++)
        sorted &= values[i - 1] <= values[i];
    int key = values[500];
    int *found = bsearch(&key, values, 1000, sizeof values[0], by_value);
    printf("qsort: %s; smallest %d, largest %d; bsearch %s\n", sorted ? "sorted" : "not sorted",
           values[0], values[999], found && *found == key ? "found" : "lost");

    /* Strings. */
    char words[] = "one,two,,three";
    int count = 0;
    for (char *t = strtok(words, ","); t; t = strtok(NULL, ","))
        count++;
    printf("strings: %d words, strstr %s, strlen %zu\n", count,
           strstr("milestone eight", "eight") ? "finds" : "misses", strlen("Alaya"));

    /* Files: a program file next to this one, and one that is not there. */
    FILE *f = fopen("hello", "rb");
    if (f) {
        unsigned char magic[4] = {0};
        size_t got = fread(magic, 1, 4, f);
        fseek(f, 0, SEEK_END);
        long size = ftell(f);
        fclose(f);
        printf("files: read %zu bytes, %s, size %s\n", got,
               magic[0] == 0x7f && magic[1] == 'E' ? "an ELF program" : "something else",
               size > 1000 ? "known" : "unknown");
    } else {
        printf("files: could not open hello: %s\n", strerror(errno));
    }
    errno = 0;
    f = fopen("no-such-file", "r");
    printf("files: a missing file: %s\n", f ? "opened?" : strerror(errno));

    /* Threads. */
    pthread_t t[THREADS];
    pthread_attr_t attr;
    pthread_attr_init(&attr);
    pthread_attr_setstacksize(&attr, 32 * 1024);
    int made = 0;
    for (long i = 0; i < THREADS; i++)
        made += pthread_create(&t[i], &attr, worker, (void *)i) == 0;
    long sum = 0;
    for (int i = 0; i < made; i++) {
        void *r;
        pthread_join(t[i], &r);
        sum += (long)r;
    }
    printf("threads: %d made, counter %ld (want %d), returns %ld\n", made, counter,
           THREADS * ROUNDS, sum);

    /* The clock. */
    struct timespec a, b;
    clock_gettime(CLOCK_MONOTONIC, &a);
    struct timespec nap = {0, 2 * 1000 * 1000};
    nanosleep(&nap, NULL);
    clock_gettime(CLOCK_MONOTONIC, &b);
    long waited = (b.tv_sec - a.tv_sec) * 1000000000L + (b.tv_nsec - a.tv_nsec);
    printf("clock: slept %s\n", waited >= 2000000 ? "at least 2 ms" : "too little");
    printf("time: %s\n", time(NULL) > 0 ? "after 1970" : "before 1970");

    printf("goodbye\n");
    return 0;
}
