# The network (milestone 8b, step 4)

One program, `network`, owns the network card and speaks the internet's
protocols. Everything else reaches the internet through it, on a channel
of its own (decision 180).

## What it does

- **The card**: virtio-net on PCI, behind the device memory guard (it may
  touch only its two ring pages and its 64 frame buffers). One interrupt,
  plus a look every 10 ms in case one was missed.
- **An address**: DHCP (discover, offer, request, acknowledge), asking for
  the network's size, its router and its names server. It asks again
  every few seconds until it has one.
- **Neighbours**: ARP, with packets kept for up to three seconds while a
  neighbour's address is asked for.
- **IPv4, ICMP, UDP, TCP**. Pings are answered. TCP is kept small:
  in-order data only (the other side sends again what came early),
  go-back-N with a timer that doubles up to eight tries, 64 KiB each way,
  the largest segment both sides agree on, a polite end (FIN both ways)
  and a reset for anything that reaches no socket.
- **The time of day** (decision 182): SNTP from `pool.ntp.org` (its
  address from the names server), asked again every hour. Before it
  answers, Alaya knows only the time since boot.

Not yet: connections from outside (nothing listens), IPv6, fragments,
renewing an address after its lease, Alaya's own names lookups for apps
(the Linux world uses the names server directly), TLS for Alaya's own
apps (Linux programs bring their own).

## Channels

A program holds a handle to the network's endpoint with its own badge
(its channel) and shares 64 KiB of transfer pages with it. Each call is
answered at once, so the network never waits for a program; a program
that wants to wait asks again (the Linux world does on its 10 ms clock).
A socket belongs to the channel that opened it: another channel's calls
on it get "no such socket". Today there are two channels: Alaya's own
checks and the Linux world.

Calls (`alaya_programs::net`): `INFO`, `OPEN` (TCP, UDP, PING), `SEND`,
`RECV`, `STATUS`, `SHUTDOWN`, `CLOSE`, `TIME`, and two test-only calls
from Alaya's channel that point it at the test internet's names and time
servers.

## Linux programs (decision 181)

The Linux world turns IPv4 sockets into network calls: `socket`,
`connect` (waiting or not), `send`/`sendto`/`sendmsg`, `recv`/`recvfrom`/
`recvmsg`, `read`/`write`, `poll`/`select`, `shutdown`, `bind` (UDP),
`getsockname`, `getpeername`, `getsockopt` (`SO_ERROR`, `SO_TYPE`),
`FIONREAD`. `setsockopt` is accepted and changes nothing. A socket shows
in `fstat` as a socket.

Names: `/etc/resolv.conf` says `nameserver 127.0.0.53`. A question sent
there goes to the names server Alaya's network uses, and the answer comes
back as if from 127.0.0.53, so a C library (musl) needs nothing special
and every name a Linux program looks up passes through Alaya.
`/etc/hosts` knows `localhost`.

`CLOCK_REALTIME` (and `gettimeofday`, `time`) give the time of day once
the network has it.

Not yet: listening and accepting, local (Unix) sockets, IPv6 sockets
(programs get "address family not supported" and use IPv4).

## Connections in your history (decision 183)

When a Linux program's socket closes, the Linux world asks the network
how many bytes went each way (`COUNTS`) and writes the connection into
the person's history through its store channel (`fs::CONNECTED`): the
program's name, the address and port, the name it looked up for that
address (learned from the names answers it passed on; lookups themselves
are written as `names`), TCP or UDP, and the bytes. The store keeps them
in the moment they were committed in, two history values each
(`store/src/connections.rs`), so they are encrypted, kept and thinned
with the rest of the history. An app can write only its own; only the
desktop and init can read them (`fs::CONNECTIONS`, newest first). Boot
check 142 reads back the Linux test program's connections.

## What an app sends: the trial (decision 184)

`lx::TRIAL` runs a Linux test program in a trial (`user/programs/src/bin/linux/trial.rs`).
Its sockets are fake: they carry `trial::FAKE` in their number, and every
call on them is answered inside the Linux world, never by the network
program. Names asked of 127.0.0.53 get made-up addresses from
198.18.0.1; TCP connections open at once and end as soon as the program
waits for an answer; what is sent is counted per place, and the first
bytes of a connection are read for a TLS ClientHello's server name.
Web addresses written in the program's file (`https://host/...`) are
added as guesses. The world prints the summary as `NAME would: ...`
lines and answers with its length and hash; boot check 143 runs the test
program `sends` this way. Trial connections are not written into the
history.

## The test internet

`cargo xtask test` runs four small services on the test machine's own
loopback (`xtask/src/testnet.rs`), which QEMU's user network shows to
Alaya as 10.0.2.2: a line service (TCP 47001, answers each line), a
names server (UDP 47053, knows `alaya.test`), a time server (UDP
47123, the machine's clock) and a publisher of releases (HTTPS 47443,
see below). The checks point Alaya at them, so the
tests need no real internet. If the services are running and Alaya does
not reach them, the test fails; the phone script has none, and Alaya says
the conversation part was skipped.

Check 140: an address, a ping to the router, sockets kept per channel,
TCP and names with the test internet, and the time of day (the test
machine checks it is its own, within five minutes). Check 141: the Linux
program `net` (musl) looks up `alaya.test` through `/etc/resolv.conf`,
talks TCP, connects without waiting and polls, meets a closed port and
an unknown name, and knows the date.

## Secure connections and downloads (decision 188)

Alaya has its own HTTPS, in Rust, with no outside libraries:

- `crypto/`: X25519, ChaCha20-Poly1305, HKDF, SHA-384 and RSA (PKCS#1
  v1.5 and PSS signatures), each tested against its standard's examples.
- `tls/` (`alaya-tls`): a TLS 1.3 client (and a server, for tests) with
  one cipher suite (TLS_CHACHA20_POLY1305_SHA256) and X25519; X.509
  chains checked by name (wildcards too), dates and RSA signatures up to
  the roots in `tls/roots/` (GTS Root R1 and ISRG Root X1 for now);
  HTTP/1.1 GET whose body is handed on in pieces as it arrives.
- `user/fetch/` (`alaya-fetch`): names, TCP and redirects over any
  network that implements its `Sockets` trait, and a publisher's
  release (`<base>/stable`, `<base>/<version>/manifest.json`,
  `<base>/<version>/<platform>/<file>`) checked by size and SHA-256 as it
  arrives.

The Linux world uses them to download programs into Linux home
(`user/programs/src/bin/linux/install.rs`, request `lx::INSTALL`).
Claude Code's source is Anthropic's own release bucket; the boot tests
use the test publisher instead, whose certificate (`tls/testdata`) only
those tests trust. It serves the test machine's own build of the Linux
test program `hello` under `/releases` (the file through a redirect) and
the same with a wrong fingerprint under `/broken`. Check 147: the world
downloads it, keeps it in Linux home and runs it (it must print what
`/bin/hello` prints), and refuses the broken release.

Not yet: other cipher suites and ECDSA certificates, session
resumption, a real source of randomness (the world's own generator for
now), and downloads that let the Linux world go on with other work
while they run.
