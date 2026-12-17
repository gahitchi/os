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
person, and then the 3D check (60 checks). The scripted desktop checks need
fixed 1280 by 800 screens and a second screen to plug in, and QEMU 8's
OpenGL windows cannot give them that: GTK fits each output to a 640 by 480
window, and SDL stops when the second output is used. They keep running
with the normal card in every other test job. QEMU 8 also cannot take a
screenshot of the screen its 3D card shows, so the two screenshot
comparisons are skipped there too.

## What comes next

- **9-2**: Linux programs reach the 3D part as on Linux: a render node
  (`/dev/dri/renderD128`) in the Linux world, answered by the screen
  driver, each program with its own context on the card.
- **9-3**: Mesa built on GitHub's machine for the Linux world: OpenGL
  (virgl) first; a spinning-cube program draws and is checked.
- **9-4**: Vulkan through Venus (QEMU 9.2 or newer, on the laptop), with
  memory the program and the card share.
- **9-5**: 3D pictures in Alaya's windows, full-screen games drawn straight
  to the screen, frame deadlines and frame times; "Why did my game
  stutter?".
- **9-6**: the game-like benchmark under full load (99 % of frames on time
  at 60 fps in QEMU).
