/* SPDX-License-Identifier: GPL-3.0-only */
/* libgreet: a small shared library of Alaya's own, for the test program
 * `shared` (milestone 8b, step 2c). */
#ifndef GREET_H
#define GREET_H
#include <stddef.h>

/* Writes a greeting for `name` into `buf`; returns its length. */
int greet(const char *name, char *buf, size_t n);
/* 1 once the library's own start code (a constructor) has run. */
int greet_ready(void);
/* How many greetings were made, by everyone in this process. */
extern int greet_count;
/* A number each thread keeps for itself, inside the library. */
void greet_keep(int v);
int greet_kept(void);
#endif
