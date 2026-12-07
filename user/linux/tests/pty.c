/* SPDX-License-Identifier: GPL-3.0-only */
/*
 * pty: a Linux program that drives a pseudo-terminal (milestone 8b, step
 * 3a), the way a terminal window drives a shell. It opens a new terminal
 * pair, types into one end and reads what the other end shows: line
 * editing, echo, the line ending, Ctrl+C reaching the program in front,
 * raw mode for full-screen programs, the window size, end of input and a
 * closed terminal. It is linked with musl and prints only what is the
 * same on any Linux machine (decision 166).
 */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/select.h>
#include <sys/wait.h>
#include <termios.h>
#include <unistd.h>

/* Read from `fd` until `want` bytes came or nothing more comes for a
 * second (a terminal passes typing on a moment later). */
static int read_some(int fd, char *buf, int want)
{
    int got = 0;
    while (got < want) {
        struct pollfd p = {fd, POLLIN, 0};
        if (poll(&p, 1, 1000) <= 0)
            break;
        int n = read(fd, buf + got, want - got);
        if (n <= 0)
            break;
        got += n;
    }
    return got;
}

/* Everything waiting at `fd`, until nothing more comes for half a
 * second. */
static int drain(int fd, char *buf, int size)
{
    int got = 0;
    while (got < size) {
        struct pollfd p = {fd, POLLIN, 0};
        if (poll(&p, 1, 500) <= 0)
            break;
        int n = read(fd, buf + got, size - got);
        if (n <= 0)
            break;
        got += n;
    }
    return got;
}

/* Bytes as text, with control bytes shown as \r, \n, \b or ^X. */
static void show(const char *what, const char *b, int n)
{
    char out[256];
    int k = 0;
    for (int i = 0; i < n && k < 240; i++) {
        unsigned char c = b[i];
        if (c == '\r') {
            out[k++] = '\\';
            out[k++] = 'r';
        } else if (c == '\n') {
            out[k++] = '\\';
            out[k++] = 'n';
        } else if (c == '\b') {
            out[k++] = '\\';
            out[k++] = 'b';
        } else if (c < 32 || c == 127) {
            out[k++] = '^';
            out[k++] = c ^ 64;
        } else {
            out[k++] = c;
        }
    }
    out[k] = 0;
    printf("%s: %d bytes \"%s\"\n", what, n, out);
}

static const char *yes(int x)
{
    return x ? "yes" : "no";
}

static const char *err_name(int e)
{
    switch (e) {
    case EIO:
        return "EIO";
    case EAGAIN:
        return "EAGAIN";
    case EINTR:
        return "EINTR";
    case ENOTTY:
        return "ENOTTY";
    case EPERM:
        return "EPERM";
    default:
        return "another error";
    }
}

static volatile sig_atomic_t interrupted;

static void on_int(int sig)
{
    (void)sig;
    interrupted = 1;
}

/* The program in front of the terminal: it takes the terminal as its
 * own, waits for a line and is interrupted by Ctrl+C. */
static void front(int slave, int ready)
{
    if (setsid() < 0 || ioctl(slave, TIOCSCTTY, 0) < 0) {
        printf("front: could not take the terminal (%s)\n", err_name(errno));
        _exit(1);
    }
    struct sigaction sa;
    memset(&sa, 0, sizeof sa);
    sa.sa_handler = on_int;
    sigaction(SIGINT, &sa, 0);
    printf("front: the terminal's front group is mine: %s\n",
           yes(tcgetpgrp(slave) == getpid()));
    printf("front: the terminal's session is mine: %s\n",
           yes(tcgetsid(slave) == getpid()));
    if (write(ready, "!", 1) != 1)
        _exit(1);
    char buf[64];
    int n = read(slave, buf, sizeof buf);
    printf("front: read ended with %d (%s), Ctrl+C reached me: %s\n", n,
           n < 0 ? err_name(errno) : "data", yes(interrupted));
    _exit(interrupted ? 7 : 1);
}

int main(void)
{
    setvbuf(stdout, 0, _IONBF, 0);
    char buf[256];
    int n;

    /* A new terminal pair. */
    int master = posix_openpt(O_RDWR | O_NOCTTY);
    if (master < 0 || grantpt(master) < 0 || unlockpt(master) < 0) {
        printf("no terminal pair (%s)\n", err_name(errno));
        return 1;
    }
    char *name = ptsname(master);
    printf("terminal pair opened, its name starts with /dev/pts/: %s\n",
           yes(name && strncmp(name, "/dev/pts/", 9) == 0));
    int slave = open(name, O_RDWR | O_NOCTTY);
    printf("program end opened: %s\n", yes(slave >= 0));
    printf("both ends are terminals: %s, the screen here is not: %s\n",
           yes(isatty(master) && isatty(slave)), yes(!isatty(1)));

    /* How a new terminal starts. */
    struct termios t;
    tcgetattr(slave, &t);
    printf("starts in line mode: %s, echo: %s, Ctrl+C signals: %s\n",
           yes(t.c_lflag & ICANON), yes(t.c_lflag & ECHO), yes(t.c_lflag & ISIG));
    printf("Enter becomes a new line: %s, new lines go out as Enter+new line: %s\n",
           yes(t.c_iflag & ICRNL), yes((t.c_oflag & OPOST) && (t.c_oflag & ONLCR)));
    printf("keys: interrupt ^%c, erase %d, end of input ^%c, kill line ^%c\n",
           t.c_cc[VINTR] ^ 64, t.c_cc[VERASE], t.c_cc[VEOF] ^ 64, t.c_cc[VKILL] ^ 64);

    /* What a program prints reaches the window with Enter+new line. */
    if (write(slave, "hi\n", 3) != 3)
        return 1;
    n = read_some(master, buf, 4);
    show("printed \"hi\\n\", the window gets", buf, n);

    /* Typing, with a mistake erased, then Enter. */
    if (write(master, "ab\177c\r", 5) != 5)
        return 1;
    n = read(slave, buf, sizeof buf);
    show("typed a, b, Backspace, c, Enter: the program reads", buf, n);
    n = drain(master, buf, sizeof buf);
    show("and the window shows", buf, n);

    /* Two lines typed at once are read one at a time. */
    if (write(master, "one\rtwo\r", 8) != 8)
        return 1;
    n = read(slave, buf, sizeof buf);
    show("two lines typed, the first read gets", buf, n);
    n = read(slave, buf, sizeof buf);
    show("the second read gets", buf, n);
    n = drain(master, buf, sizeof buf);
    show("the window shows", buf, n);

    /* Ctrl+U erases the line typed so far. */
    if (write(master, "oops\025ok\r", 8) != 8)
        return 1;
    n = read(slave, buf, sizeof buf);
    show("typed oops, Ctrl+U, ok, Enter: the program reads", buf, n);
    n = drain(master, buf, sizeof buf);
    show("the window shows", buf, n);

    /* End of input: Ctrl+D after text ends the line without a new line,
     * on an empty line it reads as the end. */
    if (write(master, "end\004", 4) != 4)
        return 1;
    n = read(slave, buf, sizeof buf);
    show("typed end, Ctrl+D: the program reads", buf, n);
    if (write(master, "\004", 1) != 1)
        return 1;
    n = read(slave, buf, sizeof buf);
    printf("Ctrl+D on an empty line reads as the end: %s\n", yes(n == 0));
    n = drain(master, buf, sizeof buf);
    show("the window shows", buf, n);

    /* Ctrl+C reaches the program in front, and only it. */
    int pipefd[2];
    if (pipe(pipefd) < 0)
        return 1;
    pid_t child = fork();
    if (child == 0) {
        close(master);
        close(pipefd[0]);
        front(slave, pipefd[1]);
    }
    close(pipefd[1]);
    if (read(pipefd[0], buf, 1) != 1)
        return 1;
    /* Until the front program waits in its read. */
    usleep(200000);
    if (write(master, "\003", 1) != 1)
        return 1;
    int status = 0;
    waitpid(child, &status, 0);
    printf("the front program ended with %d\n",
           WIFEXITED(status) ? WEXITSTATUS(status) : -1);
    n = drain(master, buf, sizeof buf);
    show("Ctrl+C shows in the window as", buf, n);
    printf("the terminal is not mine: tcgetpgrp says %s\n",
           tcgetpgrp(slave) < 0 ? err_name(errno) : "a group");

    /* The window size. */
    struct winsize ws = {.ws_row = 40, .ws_col = 132};
    ioctl(master, TIOCSWINSZ, &ws);
    struct winsize got = {0};
    ioctl(slave, TIOCGWINSZ, &got);
    printf("window set to 132x40, the program sees %dx%d\n", got.ws_col, got.ws_row);

    /* Raw mode, as full-screen programs use it. */
    struct termios raw = t;
    cfmakeraw(&raw);
    raw.c_cc[VMIN] = 1;
    raw.c_cc[VTIME] = 0;
    tcsetattr(slave, TCSANOW, &raw);
    if (write(master, "x\ry\003", 4) != 4)
        return 1;
    n = read_some(slave, buf, 4);
    show("raw mode: typed x, Enter, y, Ctrl+C, the program reads", buf, n);
    if (write(slave, "a\n", 2) != 2)
        return 1;
    n = read_some(master, buf, 2);
    show("raw mode: printed \"a\\n\", the window gets", buf, n);
    if (write(master, "abc", 3) != 3)
        return 1;
    struct pollfd pf = {slave, POLLIN, 0};
    printf("raw mode: waiting for typing finds it: %s\n", yes(poll(&pf, 1, 1000) == 1));
    int avail = 0;
    ioctl(slave, FIONREAD, &avail);
    printf("raw mode: bytes waiting %d\n", avail);
    fd_set rd;
    FD_ZERO(&rd);
    FD_SET(slave, &rd);
    struct timeval tv = {1, 0};
    printf("raw mode: select finds them: %s\n",
           yes(select(slave + 1, &rd, 0, 0, &tv) == 1 && FD_ISSET(slave, &rd)));
    n = read(slave, buf, sizeof buf);
    show("raw mode: the program reads", buf, n);
    raw.c_cc[VMIN] = 0;
    tcsetattr(slave, TCSANOW, &raw);
    n = read(slave, buf, sizeof buf);
    printf("raw mode, nothing typed, no minimum: read gives %d\n", n);
    tcsetattr(slave, TCSANOW, &t);

    /* A closed window: the program's end reads the end, and its writes
     * fail. */
    int m2 = posix_openpt(O_RDWR | O_NOCTTY);
    unlockpt(m2);
    int s2 = open(ptsname(m2), O_RDWR | O_NOCTTY);
    close(m2);
    n = read(s2, buf, sizeof buf);
    printf("window closed: the program reads %d\n", n);
    n = write(s2, "x", 1);
    printf("window closed: the program writes %d (%s)\n", n, n < 0 ? err_name(errno) : "ok");
    close(s2);

    /* A closed program end: the window reads what was left, then EIO. */
    if (write(slave, "bye\n", 4) != 4)
        return 1;
    close(slave);
    n = drain(master, buf, sizeof buf);
    show("program end closed: the window still gets", buf, n);
    n = read(master, buf, sizeof buf);
    printf("then reading gives %d (%s)\n", n, n < 0 ? err_name(errno) : "data");
    close(master);
    printf("pty: done\n");
    return 0;
}
