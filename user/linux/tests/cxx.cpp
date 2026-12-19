// SPDX-License-Identifier: GPL-3.0-only
/*
 * cxx: a C++ program as big C++ programs are written (milestone 9, step
 * 3a): the standard containers and text, exceptions thrown through
 * several calls and caught (the unwinder reads the program's own tables),
 * objects made before main and undone after it, threads with locks, a
 * condition and an atomic wait, per-thread objects, shared pointers and
 * text formatting. Built with LLVM's C++ library on musl; it must print
 * the same on Linux and in Alaya.
 */
#include <algorithm>
#include <atomic>
#include <charconv>
#include <chrono>
#include <condition_variable>
#include <cstdio>
#include <cstdlib>
#include <functional>
#include <iostream>
#include <map>
#include <memory>
#include <mutex>
#include <numeric>
#include <sstream>
#include <stdexcept>
#include <string>
#include <thread>
#include <unordered_map>
#include <vector>

namespace {

// Each line goes out when it ends, so a run that stops shows how far
// it got (the output is the same).
struct Unbuffered {
    Unbuffered() { std::setvbuf(stdout, nullptr, _IOLBF, 0); }
};
Unbuffered unbuffered;

// Made before main, undone after it, in reverse order.
struct Announce {
    const char *name;
    explicit Announce(const char *n) : name(n) { std::printf("made before main: %s\n", n); }
    ~Announce() { std::printf("undone after main: %s\n", name); }
};
Announce first("first");
Announce second("second");

struct Broken : std::runtime_error {
    int depth;
    Broken(const std::string &what, int d) : std::runtime_error(what), depth(d) {}
};

int counted = 0;

struct Counted {
    Counted() { ++counted; }
    ~Counted() { --counted; }
};

int dig(int depth)
{
    Counted keep; // undone on the way out, by the unwinder
    if (depth == 5)
        throw Broken("too deep", depth);
    return dig(depth + 1) + 1;
}

// One per thread, undone when the thread ends.
std::atomic<int> goodbyes{0};
struct PerThread {
    int uses = 0;
    ~PerThread() { goodbyes.fetch_add(1); }
};
thread_local PerThread mine;

} // namespace

int main(int argc, char **argv)
{
    std::cout << "cxx: " << argc << " words:";
    for (int i = 1; i < argc; i++)
        std::cout << ' ' << argv[i];
    std::cout << '\n';

    // Containers and text.
    std::vector<std::string> words{"pear", "apple", "fig", "banana", "cherry"};
    std::sort(words.begin(), words.end());
    std::ostringstream joined;
    for (const auto &w : words)
        joined << w << (&w == &words.back() ? "" : ",");
    std::cout << "sorted: " << joined.str() << '\n';

    std::map<std::string, int> lengths;
    for (const auto &w : words)
        lengths[w] = static_cast<int>(w.size());
    std::cout << "longest: "
              << std::max_element(lengths.begin(), lengths.end(),
                                  [](auto &a, auto &b) { return a.second < b.second; })
                     ->first
              << '\n';

    std::unordered_map<int, int> squares;
    for (int i = 0; i < 1000; i++)
        squares[i] = i * i;
    long sum = 0;
    for (auto &[k, v] : squares)
        sum += v;
    std::cout << "squares: " << squares.size() << " sum " << sum << '\n';

    std::vector<int> v(100);
    std::iota(v.begin(), v.end(), 1);
    std::cout << "1..100 adds to " << std::accumulate(v.begin(), v.end(), 0) << '\n';

    // Numbers to text and back, exactly.
    char buf[64];
    auto r = std::to_chars(buf, buf + sizeof buf, 0.1 + 0.2);
    std::cout << "0.1 + 0.2 = " << std::string(buf, r.ptr) << '\n';
    *r.ptr = 0;
    double back = std::strtod(buf, nullptr);
    std::cout << "read back: " << (back == 0.1 + 0.2 ? "same" : "different") << '\n';
    r = std::to_chars(buf, buf + sizeof buf, static_cast<unsigned __int128>(1) << 100);
    std::cout << "2^100 = " << std::string(buf, r.ptr) << '\n';

    // Exceptions through five calls; everything made on the way undone.
    try {
        dig(0);
        std::cout << "no exception?\n";
    } catch (const Broken &e) {
        std::cout << "caught: " << e.what() << " at depth " << e.depth << ", left alive "
                  << counted << '\n';
    }
    try {
        std::vector<int> small(3);
        (void)small.at(7);
    } catch (const std::out_of_range &) {
        std::cout << "caught: out of range\n";
    }
    try {
        throw 42;
    } catch (int n) {
        std::cout << "caught: the number " << n << '\n';
    }

    // Shared pointers and functions.
    auto shared = std::make_shared<std::string>("shared text");
    std::weak_ptr<std::string> weak = shared;
    std::function<size_t()> size_of = [shared] { return shared->size(); };
    std::cout << "holders: " << shared.use_count() << ", size " << size_of() << '\n';
    size_of = nullptr;
    shared.reset();
    std::cout << "after letting go: " << (weak.expired() ? "gone" : "still here") << '\n';

    // Threads: a lock, a condition, an atomic wait.
    std::mutex lock;
    std::condition_variable ready;
    int turn = 0;
    long total = 0;
    std::atomic<int> started{0};
    std::vector<std::thread> threads;
    for (int t = 0; t < 4; t++) {
        threads.emplace_back([&, t] {
            mine.uses++;
            started.fetch_add(1);
            started.notify_all();
            std::unique_lock<std::mutex> hold(lock);
            ready.wait(hold, [&] { return turn == t; });
            for (int i = 1; i <= 1000; i++)
                total += i * (t + 1);
            turn++;
            ready.notify_all();
        });
    }
    for (int seen = started.load(); seen < 4; seen = started.load())
        started.wait(seen);
    for (auto &t : threads)
        t.join();
    std::cout << "threads: total " << total << ", turns " << turn << ", per-thread goodbyes "
              << goodbyes.load() << '\n';

    auto t0 = std::chrono::steady_clock::now();
    std::this_thread::sleep_for(std::chrono::milliseconds(20));
    auto slept = std::chrono::steady_clock::now() - t0;
    std::cout << "slept at least 20 ms: "
              << (slept >= std::chrono::milliseconds(20) ? "yes" : "no") << '\n';

    std::cout << "done" << std::endl;
    return 0;
}
