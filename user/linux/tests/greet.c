/* SPDX-License-Identifier: GPL-3.0-only */
/* libgreet: a shared library that itself uses the shared C library, has
 * start code, a variable programs see, and per-thread storage. */
#include <stdio.h>
#include "greet.h"

int greet_count;
static int ready;
static __thread int kept = 5;

__attribute__((constructor)) static void start(void) { ready = 1; }

int greet_ready(void) { return ready; }

int greet(const char *name, char *buf, size_t n)
{
    greet_count++;
    return snprintf(buf, n, "Hello, %s, from a shared library (greeting %d)", name, greet_count);
}

void greet_keep(int v) { kept = v; }
int greet_kept(void) { return kept; }
