/* SPDX-License-Identifier: GPL-3.0-only */
/*
 * bigfile: files bigger than the Linux world holds at once (milestone
 * 8b, step 5c). Writes 12 MiB in Linux home, reads it back whole, at
 * places and through a mapping, cuts and grows it, then starts a program
 * from a copy of itself there. Linked with musl; it must print the same
 * on Linux and in Alaya. It works in $TMPDIR if that is set (on Linux),
 * else in /home (Alaya's Linux home).
 */
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <unistd.h>

#define MiB (1024UL * 1024)
#define SIZE (12 * MiB)

/* The byte at `at`. */
static unsigned char pattern(unsigned long at)
{
    unsigned long w = (at / 4) * 2654435761UL;
    return (unsigned char)(w >> (8 * (at % 4)));
}

static unsigned char chunk[MiB];

static int same(const unsigned char *b, unsigned long at, unsigned long n)
{
    for (unsigned long i = 0; i < n; i++)
        if (b[i] != pattern(at + i))
            return 0;
    return 1;
}

int main(int argc, char **argv)
{
    if (argc > 1 && strcmp(argv[1], "child") == 0) {
        printf("a program started from a copy in the folder: yes\n");
        return 0;
    }
    const char *dir = getenv("TMPDIR");
    if (!dir)
        dir = "/home";
    char path[256], copy[256];
    snprintf(path, sizeof path, "%s/bigfile.bin", dir);
    snprintf(copy, sizeof copy, "%s/bigfile-copy", dir);

    int fd = open(path, O_WRONLY | O_CREAT | O_TRUNC, 0644);
    if (fd < 0) {
        printf("cannot make the file\n");
        return 1;
    }
    for (unsigned long at = 0; at < SIZE; at += MiB) {
        for (unsigned long i = 0; i < MiB; i++)
            chunk[i] = pattern(at + i);
        if (write(fd, chunk, MiB) != (ssize_t)MiB) {
            printf("writing failed at %lu MiB\n", at / MiB);
            return 1;
        }
    }
    close(fd);
    struct stat st;
    stat(path, &st);
    printf("wrote %lu MiB, its size: %lu MiB\n", SIZE / MiB, (unsigned long)st.st_size / MiB);

    /* Read back whole, in odd pieces. */
    fd = open(path, O_RDONLY);
    unsigned long at = 0;
    int ok = 1;
    for (;;) {
        ssize_t n = read(fd, chunk, 65536 + 13);
        if (n <= 0)
            break;
        ok &= same(chunk, at, (unsigned long)n);
        at += (unsigned long)n;
    }
    printf("read back: %s, %lu MiB\n", ok ? "same" : "different", at / MiB);

    /* At places. */
    unsigned long places[] = {0, 12345678, SIZE - 5, 4095, 8 * MiB - 2};
    ok = 1;
    for (int i = 0; i < 5; i++) {
        unsigned char b[64];
        ssize_t n = pread(fd, b, sizeof b, (off_t)places[i]);
        unsigned long want = SIZE - places[i] < 64 ? SIZE - places[i] : 64;
        ok &= n == (ssize_t)want && same(b, places[i], want);
    }
    printf("read at five places: %s\n", ok ? "same" : "different");

    /* Through a mapping, 1 MiB from 8 MiB on. */
    unsigned char *m = mmap(0, MiB, PROT_READ, MAP_PRIVATE, fd, (off_t)(8 * MiB));
    printf("mapped: %s\n", m != MAP_FAILED && same(m, 8 * MiB, MiB) ? "same" : "different");
    if (m != MAP_FAILED)
        munmap(m, MiB);
    close(fd);

    /* Cut to 10 MiB and 100 bytes, grow to 11 MiB: zeros past the cut. */
    fd = open(path, O_RDWR);
    ftruncate(fd, (off_t)(10 * MiB + 100));
    ftruncate(fd, (off_t)(11 * MiB));
    unsigned char b[200];
    pread(fd, b, sizeof b, (off_t)(10 * MiB));
    int kept = same(b, 10 * MiB, 100);
    int zeros = 1;
    for (int i = 100; i < 200; i++)
        zeros &= b[i] == 0;
    lseek(fd, 0, SEEK_END);
    write(fd, "end", 3);
    fstat(fd, &st);
    close(fd);
    printf("cut and grown: %s, then zeros: %s, size %lu\n", kept ? "kept" : "lost",
           zeros ? "yes" : "no", (unsigned long)st.st_size);

    /* A copy of this program in the folder, started. */
    int me = open("/proc/self/exe", O_RDONLY);
    int out = open(copy, O_WRONLY | O_CREAT | O_TRUNC, 0755);
    ssize_t n;
    while ((n = read(me, chunk, sizeof chunk)) > 0)
        write(out, chunk, (size_t)n);
    close(me);
    fchmod(out, 0755);
    close(out);
    fflush(stdout);
    pid_t c = fork();
    if (c == 0) {
        execl(copy, copy, "child", (char *)0);
        printf("the copy did not start\n");
        _exit(1);
    }
    int ws = 0;
    waitpid(c, &ws, 0);
    printf("it ended with %d\n", WIFEXITED(ws) ? WEXITSTATUS(ws) : -1);

    unlink(copy);
    printf("removed: %s\n", unlink(path) == 0 ? "yes" : "no");
    return 0;
}
