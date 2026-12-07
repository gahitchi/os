/* SPDX-License-Identifier: GPL-3.0-only */
/*
 * ask: a small interactive Linux program for Alaya's terminal app
 * (milestone 8b, step 3b). It says whether it runs in a terminal and how
 * big the window is, asks your name, greets you, then waits for a second
 * line or Ctrl+C. Linked with musl; it runs the same on any Linux
 * machine in a terminal.
 */
#include <signal.h>
#include <stdio.h>
#include <string.h>
#include <sys/ioctl.h>
#include <unistd.h>

int main(void)
{
    struct winsize ws = {0};
    if (isatty(0) && ioctl(0, TIOCGWINSZ, &ws) == 0)
        printf("This is a terminal, %d columns by %d rows.\n", ws.ws_col, ws.ws_row);
    else
        printf("This is not a terminal.\n");
    printf("What is your name? ");
    fflush(stdout);
    char name[128];
    if (!fgets(name, sizeof name, stdin)) {
        printf("\nNobody there. Goodbye.\n");
        return 0;
    }
    name[strcspn(name, "\n")] = 0;
    printf("Hello, %s.\n", name);
    printf("Type one more line, or press Ctrl+C to stop me.\n");
    fflush(stdout);
    char more[128];
    if (!fgets(more, sizeof more, stdin)) {
        printf("The end of typing. Goodbye.\n");
        return 0;
    }
    more[strcspn(more, "\n")] = 0;
    printf("You wrote %zu letters. Goodbye.\n", strlen(more));
    return 0;
}
