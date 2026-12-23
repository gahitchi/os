# Fast graphics (milestone 9)

Alaya draws its desktop itself, pixel by pixel, on the processor. Games and
3D apps need the graphics card instead. Until Alaya has its own driver for
a real card (milestone 12), it runs inside QEMU, and QEMU's screen card has
a **3D part**: Alaya sends it drawing work, and QEMU hands that work to the
graphics driver of the machine it runs on. On the reference laptop that is
the real NVIDIA card, so Alaya gets real speed long before it has an NVIDIA
driver.

## Step 9-1: the card's 3D part draws for Alaya

The screen driver (`user/programs/src/bin/gpu.rs`) now asks the card for
its 3D part when it starts (the virtio GPU's `VIRGL` feature, and
`CONTEXT_INIT` for other kinds of contexts). If the card has one, the
driver checks it once:

1. It asks which kinds of 3D work the card offers (its "capability sets":
   `virgl` and `virgl2` are OpenGL-style drawing, `venus` is Vulkan).
2. It makes a drawing context on the card, and a 16 by 16 picture the card
   may draw into, kept in a small part of the driver's own memory that the
   device memory guard lets the card reach.
3. It sends the card a short list of drawing commands: a surface on the
   picture, draw into it, fill it with one colour (red 0.2, green 0.6,
   blue 1.0).
4. It asks the card to copy the picture back, and to answer only when the
   drawing is done, and looks at the middle pixel: it must be 51, 153, 255.
5. It tidies up: the picture and the context are removed.

The result is in the screen driver's shared page (`ScreenPage::gpu3d`,
`gpu3d_kinds`, `gpu3d_pixel`, `gpu3d_us`, `gpu3d_error`). The screen works
either way: a card without a 3D part is still a screen, and Alaya draws by
itself as before. A driver started again after a crash keeps the first
answer.

The last boot check reads it: the card drew and Alaya read the picture back, or the
card has no 3D part. A machine started with `--gpu3d` must draw.

## Step 9-2: Linux programs reach the 3D part

Linux programs draw on the card the way they do on Linux: through the
**render node**, `/dev/dri/renderD128`, and the requests of Linux's virtio
GPU driver (`virtgpu_drm.h`), which is what Mesa uses (decision 202).

The screen driver now has a **3D window** for this
([`seat::g3d`](../user/programs/src/lib.rs)):

- An endpoint, given to it as its fourth handle. It answers calls between
  frames, each one when the card is done: what the card offers, the
  card's description of a kind of work, contexts, pictures, drawing
  commands and copies between a picture and its memory.
- The **3D memory**: eight 2 MiB pages (16 MiB) that the card reaches, the
  screen driver maps and the Linux world maps. Drawing commands, the
  card's descriptions and the pictures' memory all live there. The driver
  checks every offset against it, so a client can point the card at
  nothing else (not the screen memory, not the driver's own pages).
- Each client names its own contexts; the driver gives each a context of
  its own on the card and attaches a picture only to the context it was
  made for. The card then refuses drawing that names another context's
  picture, so one program cannot draw into another's.

The Linux world (`user/programs/src/bin/linux/gpu.rs`) shows
`/dev/dri/renderD128` only when the card draws. Each open of it is one
context, made on first use as Linux does (or by `CONTEXT_INIT` for another
kind of work). It answers:

| Request | What the world does |
|---|---|
| `DRM_IOCTL_VERSION` | `virtio_gpu` 0.1.0 |
| `GETPARAM` | 3D yes, the kinds of work the card offers, contexts of other kinds if the card has them; blobs and shared memory not yet |
| `GET_CAPS` | the card's description of a kind of work, copied out of the 3D memory |
| `CONTEXT_INIT` | a context for the kind of work named |
| `RESOURCE_CREATE` / `RESOURCE_INFO` | a picture, with its memory in the 3D memory |
| `MAP` + `mmap` | the picture's memory in the program |
| `EXECBUFFER` | the program's drawing commands go to its context |
| `TRANSFER_TO_HOST` / `TRANSFER_FROM_HOST` | copies between a picture and its memory |
| `WAIT` | nothing to wait for: every request already waited for the card |
| `GEM_CLOSE` | the picture is removed and its memory given back |

A program's mapping of a picture is its own pages with a copy, kept in step
at the points Linux programs already mark: the copy goes to the 3D memory
before each transfer to the card and comes back after each transfer from
it. Memory the program and the card truly share comes with Vulkan (9-4).
Closing the last descriptor of a render node ends its context and its
pictures; a world started again tells the driver to forget what it made
before.

The test program `user/linux/tests/gpu.c` asks what the card offers, makes
a 16 by 16 picture, has the card fill it with orange, copies it back and
reads it through a mapping. A second open of the render node then tries to
fill the first one's picture with green: the card refuses, and the picture
stays orange. Boot check 152 (after the 3D check) runs it: with a 3D part
it must draw and be kept apart; without one there must be no render node.
A machine started with `--gpu3d` leaves the desktop to a person, so the
check starts the Linux world itself (63 checks there, with the C++ check
and the cube below).

## Step 9-3a: the C++ library

Mesa, the 3D library Linux programs draw with, is written partly in C++
(its shader compiler), as many big Linux programs are. C++ programs need a
C++ library beside the C library: containers, text, threads, and
exceptions, which jump back through several calls and undo everything
made on the way.

`xtask/src/cxx.rs` builds LLVM's C++ library (libc++, its exception
support libc++abi, and the unwinder libunwind) from LLVM's 18.1.8 source,
checked by its SHA-256, on Alaya's musl, for each processor family, the
same way musl and the ported programs are built. The three are joined into
one static `libc++.a`, made so that it can also go inside a shared library,
as Mesa's drivers are. musl has no helper for clean-up of per-thread
objects, so libc++abi uses its own; the compiler's helpers come from
Rust's copy for Linux on musl. Building it needs `cmake` and `ninja`. The
three Linux kernel names for futexes that LLVM's library needs and musl
does not carry are in `user/linux/include/linux/futex.h`.

The test program `user/linux/tests/cxx.cpp` sorts, counts and formats with
the standard containers, throws an exception through five calls and checks
that everything made on the way was undone, has four threads take turns
with a lock, a condition and an atomic wait, uses per-thread objects and
shared pointers, and prints from objects made before `main` and undone
after it. Boot check 153 runs it; the two-world check compares its output
with the same file run on Linux.

## Step 9-3b: Mesa, and a turning cube

Linux programs and games do not talk to a card themselves. They ask for
drawing in a common language, OpenGL, and a library turns that into work
for the card. On Linux that library is **Mesa**.

`xtask/src/mesa.rs` builds Mesa 26.3.2 from its source for each processor
family, on Alaya's musl and the C++ library above, checked by its SHA-256
like everything else that is fetched. Only what is needed is built: the
driver for the virtio screen card (`virgl`), EGL (how a program asks for a
drawing place) and OpenGL ES; desktop OpenGL is inside the driver too. No
drivers for other cards, no window systems yet, no software drawing. The
Linux world shows three shared libraries in `/lib`: `libEGL.so.1`,
`libGLESv2.so.2` and `libgallium-26.3.2.so`, the driver both use.

Mesa's build is written in Python (its build tool Meson, and scripts that
write parts of its source): Mesa's own choice, used only while building.
Nothing of it goes into Alaya. Building needs `bison`, `flex`,
`pkg-config` and `python3` with `mako` and `yaml`; Meson itself is fetched
at a fixed version.

What the Linux world learned for it:

- **Finding the card.** Mesa looks for the card by its device number, so
  `stat` now gives `/dev/dri/renderD128` its number (226, 128), and a small
  `/sys` describes one virtio screen card (`linux/sysfs.rs`). It is always
  the same description at the same made-up place: a program learns that it
  can draw, nothing about the machine. Without a 3D part there is no
  `/sys`.
- **Uploads inside the drawing commands.** Mesa puts many copies from a
  picture's memory to the card in the middle of its drawing commands. The
  world looks for them before it hands the commands on, and brings the
  program's copy of that memory in step first (and back afterwards, for
  copies from the card).
- **Fences.** A program may ask for a file that says when the card is done.
  Every request already waits for the card, so the file is ready at once.
- The 3D memory grew from 8 to 16 MiB.

The test program `user/linux/tests/cube.c` draws a turning cube with
OpenGL ES: a colour and a checkered pattern on each face, in perspective,
60 frames, with only the depth buffer keeping the far faces behind the near
ones. For five of the frames it copies the picture back and works out by
itself, for a grid of points, which square of which face a line from the
camera through that point meets first. The card must have drawn that
colour there. Boot check 154 runs it. On a card without a 3D part the same
check makes sure that Mesa loads (on both processor families) and says
politely that there is nothing to draw with.

Not yet: programs get their picture back by copying it. A window on
Alaya's desktop that shows it comes with step 9-5, and memory that the
program and the card truly share with step 9-4.

## Trying it

```
cargo xtask run --gpu3d       # QEMU's window with OpenGL (gtk,gl=on)
cargo xtask test --gpu3d      # the boot test, the 3D check must draw
```

`--gpu3d` uses QEMU's `virtio-gpu-gl-pci` card, which needs a QEMU display
that can do OpenGL (`gtk,gl=on` by default). On Ubuntu, QEMU's OpenGL part
is the `qemu-system-modules-opengl` package. On a machine without a
screen, start an invisible one first (`Xvfb :9 &` and `DISPLAY=:9`): Mesa
then draws on the processor (llvmpipe), slowly but correctly. That is how
GitHub's test machine runs the "3D screen card" job.

`cargo xtask test --gpu3d` boots the way `cargo xtask run --gpu3d` does:
the boot checks run up to the desktop's first setup, which is left to a
person, then the 3D check, the render node check, the C++ check and the cube (63 checks). The scripted desktop checks need
fixed 1280 by 800 screens and a second screen to plug in, and QEMU 8's
OpenGL windows cannot give them that: GTK fits each output to a 640 by 480
window, and SDL stops when the second output is used. They keep running
with the normal card in every other test job. QEMU 8 also cannot take a
screenshot of the screen its 3D card shows, so the two screenshot
comparisons are skipped there too.

## What comes next

- **9-4**: Vulkan through Venus (QEMU 9.2 or newer, on the laptop), with
  memory the program and the card share.
- **9-5**: 3D pictures in Alaya's windows, full-screen games drawn straight
  to the screen, frame deadlines and frame times; "Why did my game
  stutter?".
- **9-6**: the game-like benchmark under full load (99 % of frames on time
  at 60 fps in QEMU).
