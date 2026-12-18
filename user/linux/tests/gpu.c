/* SPDX-License-Identifier: GPL-3.0-only */
/*
 * gpu: draws on the screen card through Linux's render node,
 * /dev/dri/renderD128, with the requests of Linux's virtio GPU driver
 * (the ones Mesa makes; milestone 9, step 2). Linked with musl.
 *
 * It asks what the card offers, makes a 16 by 16 picture, has the card
 * fill it with orange, copies it back and reads it through a mapping.
 * Then a second open of the render node (a second program, as far as the
 * card knows) tries to fill the first one's picture with green: the card
 * must refuse, and the picture stays orange.
 *
 * Exit 0: all of that held. Exit 2: there is no render node (the card has
 * no 3D part). Exit 1: something else went wrong.
 */
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <unistd.h>

/* Linux's DRM and virtio GPU requests (drm.h, virtgpu_drm.h). */
struct drm_version {
    int major, minor, patch;
    size_t name_len;
    char *name;
    size_t date_len;
    char *date;
    size_t desc_len;
    char *desc;
};
struct getparam {
    uint64_t param;
    uint64_t value;
};
struct get_caps {
    uint32_t id, version;
    uint64_t addr;
    uint32_t size, pad;
};
struct resource_create {
    uint32_t target, format, bind, width, height, depth, array_size;
    uint32_t last_level, nr_samples, flags, bo_handle, res_handle, size, stride;
};
struct box3d {
    uint32_t x, y, z, w, h, d;
};
struct transfer {
    uint32_t bo_handle;
    struct box3d box;
    uint32_t level, offset, stride, layer_stride;
};
struct execbuffer {
    uint32_t flags, size;
    uint64_t command, bo_handles;
    uint32_t num_bo_handles;
    int32_t fence_fd;
};
struct map {
    uint64_t offset;
    uint32_t handle, pad;
};
struct wait {
    uint32_t handle, flags;
};

#define DRM_IOWR(nr, type) _IOWR('d', nr, type)
#define DRM_IOCTL_VERSION DRM_IOWR(0x00, struct drm_version)
#define VIRTGPU_MAP DRM_IOWR(0x41, struct map)
#define VIRTGPU_EXECBUFFER DRM_IOWR(0x42, struct execbuffer)
#define VIRTGPU_GETPARAM DRM_IOWR(0x43, struct getparam)
#define VIRTGPU_RESOURCE_CREATE DRM_IOWR(0x44, struct resource_create)
#define VIRTGPU_TRANSFER_FROM_HOST DRM_IOWR(0x46, struct transfer)
#define VIRTGPU_WAIT DRM_IOWR(0x48, struct wait)
#define VIRTGPU_GET_CAPS DRM_IOWR(0x49, struct get_caps)

#define SIZE 16

static int fail(const char *what)
{
    printf("gpu: %s failed (errno %d)\n", what, errno);
    return 1;
}

static uint32_t f2u(float f)
{
    uint32_t u;
    memcpy(&u, &f, 4);
    return u;
}

/* virgl's drawing commands: a surface on picture `res`, draw into it,
 * fill it with one colour. */
static int fill(int fd, uint32_t res, float r, float g, float b)
{
    uint32_t c[] = {
        1 | 8 << 8 | 5 << 16, 1, res, 2, 0, 0, /* surface 1 on res */
        5 | 3 << 16, 1, 0, 1,                 /* framebuffer: surface 1 */
        7 | 8 << 16, 1 << 2, f2u(r), f2u(g), f2u(b), f2u(1.0f), 0, 0, 0,
    };
    struct execbuffer x = {0};
    x.size = sizeof c;
    x.command = (uintptr_t)c;
    x.fence_fd = -1;
    return ioctl(fd, VIRTGPU_EXECBUFFER, &x);
}

/* Copy picture `bo` back from the card and wait for it. */
static int copy_back(int fd, uint32_t bo)
{
    struct transfer t = {0};
    t.bo_handle = bo;
    t.box.w = SIZE;
    t.box.h = SIZE;
    t.box.d = 1;
    t.stride = SIZE * 4;
    if (ioctl(fd, VIRTGPU_TRANSFER_FROM_HOST, &t))
        return -1;
    struct wait w = {bo, 0};
    return ioctl(fd, VIRTGPU_WAIT, &w);
}

int main(void)
{
    int fd = open("/dev/dri/renderD128", O_RDWR | O_CLOEXEC);
    if (fd < 0 && errno == ENOENT) {
        printf("gpu: no render node (the screen card has no 3D part)\n");
        return 2;
    }
    if (fd < 0)
        return fail("open");

    char name[32] = {0};
    struct drm_version v = {0};
    v.name = name;
    v.name_len = sizeof name - 1;
    if (ioctl(fd, DRM_IOCTL_VERSION, &v))
        return fail("version");
    printf("gpu: driver %s %d.%d.%d\n", name, v.major, v.minor, v.patch);
    if (strcmp(name, "virtio_gpu"))
        return 1;

    int value = 0;
    struct getparam gp = {1, (uintptr_t)&value}; /* 3D features */
    if (ioctl(fd, VIRTGPU_GETPARAM, &gp) || value != 1)
        return fail("3D features");
    gp.param = 7; /* kinds of 3D work */
    if (ioctl(fd, VIRTGPU_GETPARAM, &gp))
        return fail("kinds");
    printf("gpu: 3D yes, kinds of work %#x\n", value);

    /* virgl's description of itself starts with its highest version. */
    uint32_t caps[64] = {0};
    struct get_caps gc = {1, 1, (uintptr_t)caps, sizeof caps, 0};
    if (ioctl(fd, VIRTGPU_GET_CAPS, &gc))
        return fail("capabilities");
    printf("gpu: virgl describes itself (version %u)\n", caps[0]);
    if (caps[0] == 0)
        return 1;

    struct resource_create rc = {0};
    rc.target = 2; /* a 2D texture */
    rc.format = 2; /* B8G8R8X8 */
    rc.bind = 2;   /* drawn into */
    rc.width = SIZE;
    rc.height = SIZE;
    rc.depth = 1;
    rc.array_size = 1;
    rc.size = SIZE * SIZE * 4;
    rc.stride = SIZE * 4;
    if (ioctl(fd, VIRTGPU_RESOURCE_CREATE, &rc))
        return fail("picture");
    printf("gpu: a %dx%d picture\n", SIZE, SIZE);

    struct map m = {0, rc.bo_handle, 0};
    if (ioctl(fd, VIRTGPU_MAP, &m))
        return fail("map");
    uint32_t *px = mmap(0, rc.size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, m.offset);
    if (px == MAP_FAILED)
        return fail("mmap");

    if (fill(fd, rc.res_handle, 1.0f, 0.4f, 0.0f) || copy_back(fd, rc.bo_handle))
        return fail("drawing");
    uint32_t mid = px[SIZE / 2 * SIZE + SIZE / 2] & 0xffffff;
    printf("gpu: the card filled it with %06x\n", mid);
    if (mid != 0xff6600)
        return 1;

    /* A second program's context must not reach this picture. */
    int other = open("/dev/dri/renderD128", O_RDWR | O_CLOEXEC);
    if (other < 0)
        return fail("second open");
    int refused = fill(other, rc.res_handle, 0.0f, 1.0f, 0.0f) != 0;
    if (copy_back(fd, rc.bo_handle))
        return fail("second copy");
    mid = px[SIZE / 2 * SIZE + SIZE / 2] & 0xffffff;
    printf("gpu: another program's drawing into it was %s; it is still %06x\n",
           refused ? "refused" : "ignored", mid);
    if (mid != 0xff6600)
        return 1;
    close(other);

    munmap(px, rc.size);
    close(fd);
    printf("gpu: done\n");
    return 0;
}
