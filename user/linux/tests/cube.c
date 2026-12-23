/* SPDX-License-Identifier: GPL-3.0-only */
/*
 * cube: a turning cube, drawn with OpenGL ES the way Linux programs draw
 * (milestone 9, step 3b). It asks EGL for a way to draw without a window,
 * and the 3D library Mesa finds the screen card through the render node.
 * Linked with musl, sharing libEGL.so.1 and libGLESv2.so.2.
 *
 * Each face has its own colour and a checkered pattern (a texture). The
 * camera sees it in perspective, and nothing but the depth buffer keeps
 * the far faces behind the near ones. For some frames the program copies
 * the picture back and works out by itself, for a grid of points, which
 * square of which face a line from the camera through that point meets
 * first; the card must have drawn that colour there.
 *
 * Exit 0: every point was right. Exit 2: there is no render node (the
 * card has no 3D part), and EGL said so instead of drawing. Exit 1:
 * something else went wrong.
 */
#include <EGL/egl.h>
#include <EGL/eglext.h>
#include <GLES2/gl2.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

#define SIZE 256
#define FRAMES 60
#define LOOK_EVERY 15
#define GRID 32
#define CAMERA 4.0f /* its distance from the middle of the cube */
#define ZOOM 2.0f
#define SQUARES 4 /* of the pattern, along a face */
#define TEXELS 64

static const unsigned char COLOURS[6][3] = {
    {255, 80, 60}, {60, 200, 90}, {70, 110, 255}, {255, 200, 40}, {200, 80, 230}, {60, 220, 220},
};
static const unsigned char BACK[3] = {20, 24, 36};
#define DIM 128 /* the dark squares: half as bright */

static const char *VERTEX = "attribute vec3 at;\n"
                            "attribute vec3 colour;\n"
                            "attribute vec2 place;\n"
                            "uniform mat4 view;\n"
                            "varying vec3 c;\n"
                            "varying vec2 p;\n"
                            "void main() {\n"
                            "  c = colour;\n"
                            "  p = place;\n"
                            "  gl_Position = view * vec4(at, 1.0);\n"
                            "}\n";
static const char *FRAGMENT = "precision mediump float;\n"
                              "varying vec3 c;\n"
                              "varying vec2 p;\n"
                              "uniform sampler2D pattern;\n"
                              "void main() {\n"
                              "  gl_FragColor = vec4(c * texture2D(pattern, p).r, 1.0);\n"
                              "}\n";

static int fail(const char *what)
{
    printf("cube: %s failed (EGL %#x)\n", what, eglGetError());
    return 1;
}

static double now(void)
{
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return t.tv_sec + t.tv_nsec / 1e9;
}

/* How the cube is turned in frame `n` (rows: where x, y and z go). */
static void turn(int n, float r[3][3])
{
    float a = 0.4f + n * 0.05f, b = 0.6f + n * 0.03f;
    float ca = cosf(a), sa = sinf(a), cb = cosf(b), sb = sinf(b);
    float m[3][3] = {{ca, 0, sa}, {sa * sb, cb, -ca * sb}, {-sa * cb, sb, ca * cb}};
    memcpy(r, m, sizeof m);
}

/* What a line from the camera through point (x, y) of the picture, in
 * pixels from its lower left corner, meets first: face * 2, + 1 on a dark
 * square, or -1 beside the cube. */
static int meets(float r[3][3], float x, float y)
{
    float d[3] = {(x / SIZE * 2 - 1) / ZOOM, (y / SIZE * 2 - 1) / ZOOM, -1};
    float from[3], along[3];
    for (int i = 0; i < 3; i++) {
        from[i] = r[2][i] * CAMERA;
        along[i] = r[0][i] * d[0] + r[1][i] * d[1] + r[2][i] * d[2];
    }
    float best = 1e9f;
    int found = -1;
    for (int f = 0; f < 6; f++) {
        int axis = f / 2;
        float side = f % 2 ? -1 : 1;
        if (fabsf(along[axis]) < 1e-6f)
            continue;
        float t = (side - from[axis]) / along[axis];
        float u = from[(axis + 1) % 3] + t * along[(axis + 1) % 3];
        float v = from[(axis + 2) % 3] + t * along[(axis + 2) % 3];
        if (t <= 0 || t >= best || fabsf(u) > 1 || fabsf(v) > 1)
            continue;
        best = t;
        int su = (u + 1) / 2 * SQUARES, sv = (v + 1) / 2 * SQUARES;
        found = f * 2 + ((su + sv) & 1);
    }
    return found;
}

/* Compare the picture with what the cube must look like: points looked
 * at, or -1 after the first wrong one. Points near an edge are skipped. */
static int look(int frame, const unsigned char *px)
{
    float r[3][3];
    int seen = 0;
    turn(frame, r);
    for (int j = 0; j < GRID; j++)
        for (int i = 0; i < GRID; i++) {
            int x = (i * 2 + 1) * SIZE / (GRID * 2), y = (j * 2 + 1) * SIZE / (GRID * 2);
            float cx = x + 0.5f, cy = y + 0.5f;
            int want = meets(r, cx, cy);
            if (meets(r, cx - 1.5f, cy) != want || meets(r, cx + 1.5f, cy) != want ||
                meets(r, cx, cy - 1.5f) != want || meets(r, cx, cy + 1.5f) != want)
                continue;
            const unsigned char *p = px + (y * SIZE + x) * 4;
            for (int c = 0; c < 3; c++) {
                int w = want < 0 ? BACK[c] : COLOURS[want / 2][c];
                if (want >= 0 && want % 2)
                    w = w * DIM / 255;
                if (abs(p[c] - w) > 3) {
                    printf("cube: frame %d, point %d,%d is %d,%d,%d; part %d of it should be there\n",
                           frame, x, y, p[0], p[1], p[2], want);
                    return -1;
                }
            }
            seen++;
        }
    return seen;
}

static GLuint shader(GLenum kind, const char *text)
{
    GLuint s = glCreateShader(kind);
    GLint ok = 0;
    glShaderSource(s, 1, &text, 0);
    glCompileShader(s);
    glGetShaderiv(s, GL_COMPILE_STATUS, &ok);
    if (!ok) {
        char log[400] = "";
        glGetShaderInfoLog(s, sizeof log, 0, log);
        printf("cube: shader: %s\n", log);
        return 0;
    }
    return s;
}

int main(void)
{
    /* Each line at once, so a stop shows how far it came. */
    setvbuf(stdout, 0, _IOLBF, 0);
    int card = access("/dev/dri/renderD128", F_OK) == 0;
    EGLDisplay dpy = eglGetPlatformDisplay(EGL_PLATFORM_SURFACELESS_MESA, EGL_DEFAULT_DISPLAY, 0);
    if (dpy == EGL_NO_DISPLAY)
        return fail("display");
    EGLint major = 0, minor = 0;
    if (!eglInitialize(dpy, &major, &minor)) {
        if (card)
            return fail("start");
        printf("cube: Mesa is here, but no screen card that draws\n");
        return 2;
    }
    if (!card) {
        printf("cube: EGL started without a screen card\n");
        return 1;
    }
    printf("cube: EGL %d.%d, %s\n", major, minor, eglQueryString(dpy, EGL_VENDOR));

    EGLint want[] = {EGL_SURFACE_TYPE, 0, EGL_RENDERABLE_TYPE, EGL_OPENGL_ES2_BIT, EGL_NONE};
    EGLConfig config;
    EGLint n = 0;
    if (!eglChooseConfig(dpy, want, &config, 1, &n) || n < 1)
        return fail("config");
    eglBindAPI(EGL_OPENGL_ES_API);
    EGLint version[] = {EGL_CONTEXT_CLIENT_VERSION, 2, EGL_NONE};
    EGLContext ctx = eglCreateContext(dpy, config, EGL_NO_CONTEXT, version);
    if (ctx == EGL_NO_CONTEXT || !eglMakeCurrent(dpy, EGL_NO_SURFACE, EGL_NO_SURFACE, ctx))
        return fail("context");
    printf("cube: %s\ncube: drawn by %s\n", glGetString(GL_VERSION), glGetString(GL_RENDERER));

    /* A picture to draw into, with a depth buffer. */
    GLuint fb, colour, depth;
    glGenFramebuffers(1, &fb);
    glBindFramebuffer(GL_FRAMEBUFFER, fb);
    glGenTextures(1, &colour);
    glBindTexture(GL_TEXTURE_2D, colour);
    glTexImage2D(GL_TEXTURE_2D, 0, GL_RGBA, SIZE, SIZE, 0, GL_RGBA, GL_UNSIGNED_BYTE, 0);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_NEAREST);
    glFramebufferTexture2D(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, colour, 0);
    glGenRenderbuffers(1, &depth);
    glBindRenderbuffer(GL_RENDERBUFFER, depth);
    glRenderbufferStorage(GL_RENDERBUFFER, GL_DEPTH_COMPONENT16, SIZE, SIZE);
    glFramebufferRenderbuffer(GL_FRAMEBUFFER, GL_DEPTH_ATTACHMENT, GL_RENDERBUFFER, depth);
    if (glCheckFramebufferStatus(GL_FRAMEBUFFER) != GL_FRAMEBUFFER_COMPLETE)
        return fail("picture");

    /* The pattern: light and dark squares. */
    static unsigned char texels[TEXELS][TEXELS];
    for (int y = 0; y < TEXELS; y++)
        for (int x = 0; x < TEXELS; x++)
            texels[y][x] = (x * SQUARES / TEXELS + y * SQUARES / TEXELS) & 1 ? DIM : 255;
    GLuint pattern;
    glGenTextures(1, &pattern);
    glBindTexture(GL_TEXTURE_2D, pattern);
    glTexImage2D(GL_TEXTURE_2D, 0, GL_LUMINANCE, TEXELS, TEXELS, 0, GL_LUMINANCE, GL_UNSIGNED_BYTE,
                 texels);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_NEAREST);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_NEAREST);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);

    /* The cube: four corners a face (place, colour, place in the
     * pattern), two triangles a face. */
    float corners[24][8];
    unsigned short order[36];
    for (int f = 0; f < 6; f++) {
        int axis = f / 2;
        for (int k = 0; k < 4; k++) {
            float *c = corners[f * 4 + k];
            float u = k & 1, v = k >> 1;
            c[axis] = f % 2 ? -1 : 1;
            c[(axis + 1) % 3] = u * 2 - 1;
            c[(axis + 2) % 3] = v * 2 - 1;
            for (int i = 0; i < 3; i++)
                c[3 + i] = COLOURS[f][i] / 255.0f;
            c[6] = u;
            c[7] = v;
        }
        const int two[6] = {0, 1, 2, 2, 1, 3};
        for (int k = 0; k < 6; k++)
            order[f * 6 + k] = f * 4 + two[k];
    }
    GLuint buffers[2];
    glGenBuffers(2, buffers);
    glBindBuffer(GL_ARRAY_BUFFER, buffers[0]);
    glBufferData(GL_ARRAY_BUFFER, sizeof corners, corners, GL_STATIC_DRAW);
    glBindBuffer(GL_ELEMENT_ARRAY_BUFFER, buffers[1]);
    glBufferData(GL_ELEMENT_ARRAY_BUFFER, sizeof order, order, GL_STATIC_DRAW);

    GLuint vs = shader(GL_VERTEX_SHADER, VERTEX), fs = shader(GL_FRAGMENT_SHADER, FRAGMENT);
    if (!vs || !fs)
        return 1;
    GLuint program = glCreateProgram();
    glAttachShader(program, vs);
    glAttachShader(program, fs);
    glBindAttribLocation(program, 0, "at");
    glBindAttribLocation(program, 1, "colour");
    glBindAttribLocation(program, 2, "place");
    glLinkProgram(program);
    GLint ok = 0;
    glGetProgramiv(program, GL_LINK_STATUS, &ok);
    if (!ok)
        return fail("program");
    glUseProgram(program);
    glUniform1i(glGetUniformLocation(program, "pattern"), 0);
    GLint view = glGetUniformLocation(program, "view");
    const int parts[3][2] = {{3, 0}, {3, 3}, {2, 6}};
    for (int i = 0; i < 3; i++) {
        glEnableVertexAttribArray(i);
        glVertexAttribPointer(i, parts[i][0], GL_FLOAT, GL_FALSE, sizeof corners[0],
                              (void *)(parts[i][1] * sizeof(float)));
    }
    glViewport(0, 0, SIZE, SIZE);
    glEnable(GL_DEPTH_TEST);
    glClearColor(BACK[0] / 255.0f, BACK[1] / 255.0f, BACK[2] / 255.0f, 1);

    static unsigned char px[SIZE * SIZE * 4];
    int points = 0, looked = 0;
    double start = now();
    for (int frame = 0; frame < FRAMES; frame++) {
        float r[3][3], m[16];
        turn(frame, r);
        /* Turned, moved away from the camera, in perspective (near 1, far
         * 10); column by column, as OpenGL reads it. */
        for (int c = 0; c < 3; c++) {
            m[c * 4 + 0] = r[0][c] * ZOOM;
            m[c * 4 + 1] = r[1][c] * ZOOM;
            m[c * 4 + 2] = r[2][c] * (-11.0f / 9);
            m[c * 4 + 3] = -r[2][c];
        }
        m[12] = 0;
        m[13] = 0;
        m[14] = CAMERA * 11 / 9 - 20.0f / 9;
        m[15] = CAMERA;
        glClear(GL_COLOR_BUFFER_BIT | GL_DEPTH_BUFFER_BIT);
        glUniformMatrix4fv(view, 1, GL_FALSE, m);
        glDrawElements(GL_TRIANGLES, 36, GL_UNSIGNED_SHORT, 0);
        if (frame % LOOK_EVERY == 0 || frame == FRAMES - 1) {
            glReadPixels(0, 0, SIZE, SIZE, GL_RGBA, GL_UNSIGNED_BYTE, px);
            int s = look(frame, px);
            if (s < 0)
                return 1;
            points += s;
            looked++;
        } else {
            glFinish();
        }
    }
    double took = now() - start;
    GLenum error = glGetError();
    if (error) {
        printf("cube: OpenGL error %#x\n", error);
        return 1;
    }
    printf("cube: %d frames, %.2f ms each; %d looked at, all %d points right\n", FRAMES,
           took * 1000 / FRAMES, looked, points);
    eglMakeCurrent(dpy, EGL_NO_SURFACE, EGL_NO_SURFACE, EGL_NO_CONTEXT);
    eglDestroyContext(dpy, ctx);
    eglTerminate(dpy);
    printf("cube: done\n");
    return points > 0 ? 0 : 1;
}
