/* SPDX-License-Identifier: GPL-3.0-only */
/*
 * sends: a Linux program for the trial with a fake internet ("what this
 * app sends", milestone 8b, step 4e). It looks up a name, starts a secure
 * connection there (a TLS ClientHello that names the server), waits for
 * an answer, and sends a datagram to a numeric address. Its file also
 * mentions a web address it never contacts, which the look at the file
 * reports as a guess. Linked with musl; run only as a trial.
 */
#include <arpa/inet.h>
#include <netdb.h>
#include <netinet/in.h>
#include <stdio.h>
#include <string.h>
#include <sys/socket.h>
#include <unistd.h>

/* Written in the file, never contacted. */
static const char *volatile report_to = "https://telemetry.example.net/collect";

static size_t put16(unsigned char *b, size_t v)
{
    b[0] = v >> 8;
    b[1] = v;
    return 2;
}

/* A TLS 1.3-style ClientHello asking for `host`. */
static size_t client_hello(unsigned char *b, const char *host)
{
    size_t h = strlen(host), e = 0, m = 0, n = 0;
    unsigned char ext[300], body[400];
    e += put16(ext + e, 0);     /* server_name */
    e += put16(ext + e, h + 5);
    e += put16(ext + e, h + 3); /* the list */
    ext[e++] = 0;               /* a host name */
    e += put16(ext + e, h);
    memcpy(ext + e, host, h);
    e += h;
    m += put16(body + m, 0x0303);
    memset(body + m, 7, 32);
    m += 32;
    body[m++] = 0;              /* no session */
    m += put16(body + m, 2);
    m += put16(body + m, 0x1301);
    body[m++] = 1;              /* compression: none */
    body[m++] = 0;
    m += put16(body + m, e);
    memcpy(body + m, ext, e);
    m += e;
    b[n++] = 0x16;              /* handshake record */
    n += put16(b + n, 0x0301);
    n += put16(b + n, m + 4);
    b[n++] = 1;                 /* ClientHello */
    b[n++] = 0;
    n += put16(b + n, m);
    memcpy(b + n, body, m);
    return n + m;
}

int main(void)
{
    struct addrinfo hints = {0}, *res;
    hints.ai_family = AF_INET;
    hints.ai_socktype = SOCK_STREAM;
    if (getaddrinfo("updates.example.com", "443", &hints, &res)) {
        printf("no address\n");
        return 1;
    }
    int s = socket(AF_INET, SOCK_STREAM, 0);
    if (connect(s, res->ai_addr, res->ai_addrlen)) {
        printf("no connection\n");
        return 1;
    }
    unsigned char hello[512];
    size_t k = client_hello(hello, "updates.example.com");
    printf("sent a hello of %zd bytes\n", write(s, hello, k));
    char buf[64];
    printf("the server answered %zd bytes\n", read(s, buf, sizeof buf));
    close(s);

    int u = socket(AF_INET, SOCK_DGRAM, 0);
    struct sockaddr_in to = {.sin_family = AF_INET, .sin_port = htons(9999)};
    inet_pton(AF_INET, "203.0.113.5", &to.sin_addr);
    printf("sent a datagram of %zd bytes\n",
           sendto(u, "hello, count", 12, 0, (struct sockaddr *)&to, sizeof to));
    close(u);
    printf("it knows %zu bytes of an address it never uses\n", strlen(report_to));
    return 0;
}
