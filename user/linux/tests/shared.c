/* SPDX-License-Identifier: GPL-3.0-only */
/* A Linux program as most are built today (milestone 8b, step 2c):
 * movable (position independent), and sharing its libraries instead of
 * carrying them. The loader named inside it (musl's) finds it in memory,
 * loads the C library and libgreet, links them and starts it. It must
 * print exactly what it prints on real Linux (decision 166). */
#include <dlfcn.h>
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "greet.h"

static int ready_before_main;

__attribute__((constructor)) static void early(void) { ready_before_main = greet_ready(); }

static void *worker(void *arg)
{
    (void)arg;
    int first = greet_kept();
    greet_keep(9);
    char buf[80];
    greet("a thread", buf, sizeof buf);
    puts(buf);
    return (void *)(long)(first * 10 + greet_kept());
}

static int by_length(const void *a, const void *b)
{
    return (int)strlen(*(char *const *)a) - (int)strlen(*(char *const *)b);
}

int main(int argc, char **argv)
{
    printf("shared: %d arguments:", argc - 1);
    for (int i = 1; i < argc; i++)
        printf(" %s", argv[i]);
    printf("\n");

    char buf[80];
    greet("Alaya", buf, sizeof buf);
    puts(buf);
    printf("the library started before the program: %s\n", ready_before_main ? "yes" : "no");

    /* The program sees the library's variable, and the library the
     * program's calls. */
    greet_count += 10;
    greet("again", buf, sizeof buf);
    puts(buf);

    /* Asking for the library again finds the one already loaded. */
    void *h = dlopen("libgreet.so", RTLD_NOW);
    void *f = h ? dlsym(h, "greet") : 0;
    printf("dlopen finds the same library: %s\n", f == (void *)greet ? "yes" : "no");
    int *count = h ? dlsym(h, "greet_count") : 0;
    printf("and the same variable: %s\n", count == &greet_count ? "yes" : "no");
    printf("a missing library: %s\n", dlopen("libnothere.so", RTLD_NOW) ? "found" : "not found");
    printf("a missing name: %s\n", h && dlsym(h, "nothere") ? "found" : "not found");

    /* Each thread keeps its own number inside the library. */
    greet_keep(7);
    pthread_t t;
    void *r = 0;
    if (pthread_create(&t, 0, worker, 0) || pthread_join(t, &r))
        return 2;
    printf("kept inside the library: main %d, thread %ld\n", greet_kept(), (long)r);

    /* The shared C library calls back into the program. */
    char *words[] = {"shared", "a", "library", "is"};
    qsort(words, 4, sizeof *words, by_length);
    printf("sorted by length: %s %s %s %s\n", words[0], words[1], words[2], words[3]);
    char *copy = strdup(getenv("HOME") ? getenv("HOME") : "?");
    printf("HOME is %s\n", copy);
    free(copy);
    if (h)
        dlclose(h);
    printf("greetings made: %d\n", greet_count);
    return 0;
}
