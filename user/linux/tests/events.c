/* SPDX-License-Identifier: GPL-3.0-only */
/*
 * events: Linux's event tools as a JavaScript engine's event loop uses
 * them (milestone 8b, step 5b): eventfd, timerfd and epoll, with a second
 * thread waking the first, and a thread's name. Linked with musl; it must
 * print the same on Linux and in Alaya.
 */
#include <errno.h>
#include <poll.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/epoll.h>
#include <sys/eventfd.h>
#include <sys/prctl.h>
#include <sys/syscall.h>
#include <sys/sysinfo.h>
#include <sys/timerfd.h>
#include <time.h>
#include <unistd.h>

static int efd;

static void *waker(void *arg)
{
    (void)arg;
    struct timespec t = {0, 30 * 1000 * 1000};
    nanosleep(&t, 0);
    uint64_t one = 1;
    write(efd, &one, 8);
    return 0;
}

static int cmp(const void *a, const void *b)
{
    return (int)(*(const uint64_t *)a - *(const uint64_t *)b);
}

/* Wait on `ep` and print the data of what is ready, sorted. */
static void wait_print(int ep, int ms, const char *what)
{
    struct epoll_event ev[8];
    int n = epoll_wait(ep, ev, 8, ms);
    uint64_t d[8];
    for (int i = 0; i < n; i++)
        d[i] = ev[i].data.u64;
    qsort(d, n, sizeof d[0], cmp);
    printf("%s: %d ready", what, n);
    for (int i = 0; i < n; i++)
        printf(" %llu", (unsigned long long)d[i]);
    printf("\n");
}

int main(void)
{
    uint64_t v;
    efd = eventfd(0, EFD_CLOEXEC);
    v = 3;
    write(efd, &v, 8);
    v = 4;
    write(efd, &v, 8);
    read(efd, &v, 8);
    printf("eventfd adds up: %llu\n", (unsigned long long)v);

    int sem = eventfd(2, EFD_SEMAPHORE | EFD_NONBLOCK);
    uint64_t a = 0, b = 0;
    read(sem, &a, 8);
    read(sem, &b, 8);
    int r = read(sem, &v, 8);
    printf("semaphore: %llu %llu, then %s\n", (unsigned long long)a, (unsigned long long)b,
           r < 0 && errno == EAGAIN ? "would wait" : "?");

    struct pollfd pf = {efd, POLLIN, 0};
    printf("poll on an empty eventfd: %d\n", poll(&pf, 1, 0));

    int tfd = timerfd_create(CLOCK_MONOTONIC, TFD_CLOEXEC);
    struct itimerspec its = {{0, 20 * 1000 * 1000}, {0, 20 * 1000 * 1000}};
    timerfd_settime(tfd, 0, &its, 0);
    read(tfd, &v, 8);
    printf("timer fired: %s\n", v >= 1 ? "yes" : "no");
    struct timespec t = {0, 100 * 1000 * 1000};
    nanosleep(&t, 0);
    read(tfd, &v, 8);
    printf("after 100 ms, several more: %s\n", v >= 3 ? "yes" : "no");
    struct itimerspec off = {{0, 0}, {0, 0}}, was;
    timerfd_settime(tfd, 0, &off, &was);
    printf("its interval was %ld ms\n", was.it_interval.tv_nsec / 1000000);

    int fds[2];
    pipe(fds);
    int ep = epoll_create1(EPOLL_CLOEXEC);
    struct epoll_event e = {EPOLLIN, {.u64 = 1}};
    epoll_ctl(ep, EPOLL_CTL_ADD, efd, &e);
    e.data.u64 = 2;
    epoll_ctl(ep, EPOLL_CTL_ADD, fds[0], &e);
    e.data.u64 = 3;
    epoll_ctl(ep, EPOLL_CTL_ADD, tfd, &e);
    printf("adding twice: %s\n",
           epoll_ctl(ep, EPOLL_CTL_ADD, fds[0], &e) < 0 && errno == EEXIST ? "refused" : "?");
    wait_print(ep, 0, "nothing yet");
    write(fds[1], "x", 1);
    wait_print(ep, -1, "the pipe");
    v = 5;
    write(efd, &v, 8);
    wait_print(ep, -1, "the pipe and the eventfd");
    read(fds[0], &v, 1);
    read(efd, &v, 8);
    wait_print(ep, 50, "after reading both, 50 ms");

    pthread_t th;
    pthread_create(&th, 0, waker, 0);
    wait_print(ep, -1, "another thread wakes us");
    pthread_join(th, 0);
    read(efd, &v, 8);

    struct itimerspec once = {{0, 0}, {0, 10 * 1000 * 1000}};
    timerfd_settime(tfd, 0, &once, 0);
    wait_print(ep, -1, "the timer");
    read(tfd, &v, 8);

    e.events = EPOLLIN | EPOLLONESHOT;
    e.data.u64 = 4;
    epoll_ctl(ep, EPOLL_CTL_MOD, fds[0], &e);
    write(fds[1], "y", 1);
    wait_print(ep, 0, "one shot");
    wait_print(ep, 0, "one shot again");
    epoll_ctl(ep, EPOLL_CTL_DEL, fds[0], 0);
    printf("removing twice: %s\n",
           epoll_ctl(ep, EPOLL_CTL_DEL, fds[0], 0) < 0 && errno == ENOENT ? "refused" : "?");

    char name[16] = {0};
    prctl(PR_SET_NAME, "event-loop");
    prctl(PR_GET_NAME, name);
    printf("thread name: %s\n", name);

    /* What big programs ask about the machine (Claude Code, step 5e). */
    struct sysinfo si;
    printf("sysinfo: %s\n",
           sysinfo(&si) == 0 && si.totalram > 0 && si.mem_unit > 0 &&
                   si.freeram <= si.totalram ? "memory known" : "?");
    int d1 = dup(1), d2 = dup(1);
    long cr = syscall(SYS_close_range, d1 < d2 ? d1 : d2, d1 < d2 ? d2 : d1, 0);
    printf("close_range: %s\n",
           cr == 0 && write(d1, "", 0) < 0 && errno == EBADF ? "closed" : "?");
    return 0;
}
