/* SPDX-License-Identifier: GPL-3.0-only */
/*
 * net: a Linux program on Alaya's network (milestone 8b, step 4b). It
 * looks up a name, talks to the test internet's line service over TCP,
 * connects without waiting and polls, meets a closed port and a name
 * that does not exist, and reads the time of day. Linked with musl; the names go through
 * /etc/resolv.conf as on any Linux system.
 */
#include <arpa/inet.h>
#include <errno.h>
#include <netdb.h>
#include <netinet/in.h>
#include <poll.h>
#include <stdio.h>
#include <string.h>
#include <sys/socket.h>
#include <time.h>
#include <unistd.h>

int main(void)
{
    struct addrinfo hints = {0}, *res;
    hints.ai_family = AF_INET;
    hints.ai_socktype = SOCK_STREAM;
    int r = getaddrinfo("alaya.test", "47001", &hints, &res);
    if (r) {
        printf("alaya.test: %s\n", gai_strerror(r));
        return 1;
    }
    struct sockaddr_in host = *(struct sockaddr_in *)res->ai_addr;
    char ip[32];
    inet_ntop(AF_INET, &host.sin_addr, ip, sizeof ip);
    printf("alaya.test is %s\n", ip);

    int s = socket(AF_INET, SOCK_STREAM, 0);
    if (connect(s, (struct sockaddr *)&host, sizeof host)) {
        printf("connect: %s\n", strerror(errno));
        return 1;
    }
    const char *line = "hello from Linux\n";
    write(s, line, strlen(line));
    char buf[128];
    size_t have = 0;
    while (have < sizeof buf - 1) {
        ssize_t k = read(s, buf + have, sizeof buf - 1 - have);
        if (k <= 0)
            break;
        have += k;
        if (memchr(buf, '\n', have))
            break;
    }
    buf[have] = 0;
    printf("the line service says: %s", buf);
    shutdown(s, SHUT_WR);
    printf("then it finished (%zd)\n", read(s, buf, sizeof buf));
    close(s);

    int t = socket(AF_INET, SOCK_STREAM | SOCK_NONBLOCK, 0);
    r = connect(t, (struct sockaddr *)&host, sizeof host);
    int waited = r < 0 && errno == EINPROGRESS;
    struct pollfd p = {t, POLLOUT, 0};
    poll(&p, 1, 10000);
    int err = -1;
    socklen_t len = sizeof err;
    getsockopt(t, SOL_SOCKET, SO_ERROR, &err, &len);
    printf("connect without waiting: %s, then %s\n", waited ? "in progress" : "?",
           (p.revents & POLLOUT) && err == 0 ? "connected" : "not connected");
    close(t);

    struct sockaddr_in closed = host;
    closed.sin_port = htons(47999);
    int u = socket(AF_INET, SOCK_STREAM, 0);
    r = connect(u, (struct sockaddr *)&closed, sizeof closed);
    printf("port 47999: %s\n", r ? strerror(errno) : "open?");
    close(u);

    r = getaddrinfo("nowhere.test", "80", &hints, &res);
    printf("nowhere.test: %s\n", r ? gai_strerror(r) : "found?");

    /* The time of day comes from the network: after 2026-01-01. */
    printf("the clock knows the date: %s\n", time(0) > 1767225600 ? "yes" : "no");
    return 0;
}
