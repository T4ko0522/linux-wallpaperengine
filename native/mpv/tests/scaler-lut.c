#define _POSIX_C_SOURCE 200809L
#define GL_GLEXT_PROTOTYPES 1
#include <EGL/egl.h>
#include <GL/gl.h>
#include <GL/glext.h>
#include <assert.h>
#include <stdbool.h>
#include <stdio.h>
#include <string.h>
#include <time.h>

#include "mpv/lwe_async.h"
#include "mpv/render_gl.h"

struct allocations {
    bool rendering;
    bool reject_lut;
    unsigned lut_requests;
    unsigned live;
    uint64_t last_lease;
};

static uint64_t reserve(void *opaque, uint32_t kind, uint64_t bytes)
{
    struct allocations *allocations = opaque;
    // Lanczos uses a 2x256 RGBA16F LUT. The GL backend accounts for
    // four floats per texel. Format probes also run before rendering.
    if (allocations->rendering && kind == LWE_RESOURCE_TEXTURE && bytes == 2 * 256 * 16) {
        allocations->lut_requests++;
        if (allocations->reject_lut)
            return 0;
    }
    allocations->live++;
    return ++allocations->last_lease;
}

static void release_storage(void *opaque, uint64_t lease)
{
    struct allocations *allocations = opaque;
    assert(lease && allocations->live);
    allocations->live--;
}

static void attach_shader(GLuint program, GLenum type, const char *source)
{
    GLuint shader = glCreateShader(type);
    glShaderSource(shader, 1, &source, NULL);
    glCompileShader(shader);
    GLint compiled;
    glGetShaderiv(shader, GL_COMPILE_STATUS, &compiled);
    if (!compiled) {
        char log[2048];
        glGetShaderInfoLog(shader, sizeof(log), NULL, log);
        fprintf(stderr, "%s\n", log);
    }
    assert(compiled);
    glAttachShader(program, shader);
    glDeleteShader(shader);
}

static int compile(void *opaque, const char *vertex, const char *fragment,
                   const char *compute, const char *const *attributes,
                   size_t count, unsigned *program, uint64_t *lease)
{
    (void)opaque;
    GLuint name = glCreateProgram();
    if (compute) {
        attach_shader(name, GL_COMPUTE_SHADER, compute);
    } else {
        attach_shader(name, GL_VERTEX_SHADER, vertex);
        attach_shader(name, GL_FRAGMENT_SHADER, fragment);
        for (size_t i = 0; i < count; i++)
            glBindAttribLocation(name, i, attributes[i]);
    }
    glLinkProgram(name);
    GLint linked;
    glGetProgramiv(name, GL_LINK_STATUS, &linked);
    assert(linked);
    *program = name;
    *lease = name;
    return LWE_COMPILE_READY;
}

static void release_program(void *opaque, uint64_t lease)
{
    (void)opaque;
    glDeleteProgram(lease);
}

static unsigned fences;
static bool delay_draw;

static void slow_draw(GLenum mode, GLint first, GLsizei count)
{
    if (delay_draw) {
        delay_draw = false;
        // Cross a 30 Hz frame deadline while libmpv holds the frame reference.
        nanosleep(&(struct timespec){.tv_nsec = 80000000}, NULL);
    }
    glDrawArrays(mode, first, count);
}

static GLsync count_fence(GLenum condition, GLbitfield flags)
{
    fences++;
    return glFenceSync(condition, flags);
}

static void *get_proc(void *opaque, const char *name)
{
    (void)opaque;
    if (strcmp(name, "glDrawArrays") == 0)
        return (void *)slow_draw;
    if (strcmp(name, "glFenceSync") == 0)
        return (void *)count_fence;
    return (void *)eglGetProcAddress(name);
}

static void render_scene_texture(mpv_render_context *render, mpv_render_param *args)
{
    // Scene textures use libmpv without the async compiler. The host
    // presents the FBO, so mpv never swaps to retire vsync fences.
    for (unsigned i = 0; !(mpv_render_context_update(render) & MPV_RENDER_UPDATE_FRAME); i++) {
        assert(i < 500);
        nanosleep(&(struct timespec){.tv_nsec = 10000000}, NULL);
    }
    for (unsigned i = 0; i < 120; i++) {
        assert(mpv_render_context_render(render, args) == 0);
        mpv_render_context_report_swap(render);
    }
}

static void render_video(mpv_render_context *render, mpv_render_param *args,
                         const struct allocations *allocations)
{
    int status = LWE_FRAME_NO_FRAME;
    int result = 0;
    for (unsigned i = 0; i < 500 && status == LWE_FRAME_NO_FRAME; i++) {
        mpv_render_context_update(render);
        result = mpv_render_context_render(render, args);
        status = mpv_lwe_frame_status_v1();
        if (status == LWE_FRAME_NO_FRAME)
            nanosleep(&(struct timespec){.tv_nsec = 10000000}, NULL);
    }
    if (allocations->reject_lut) {
        assert(result < 0 && status == LWE_FRAME_FAILED);
    } else {
        assert(result == 0 && status == LWE_FRAME_COMPLETE);
        mpv_render_context_report_swap(render);
    }
}

static void slow_playback(mpv_handle *mpv, mpv_render_context *render, mpv_render_param *args)
{
    assert(mpv_set_property_string(mpv, "pause", "no") == 0);
    unsigned completed = 0;
    int64_t last_target = 0;
    for (unsigned i = 0; i < 500 && completed < 3; i++) {
        nanosleep(&(struct timespec){.tv_nsec = 2000000}, NULL);
        if (!(mpv_render_context_update(render) & MPV_RENDER_UPDATE_FRAME))
            continue;
        mpv_render_frame_info info;
        mpv_render_param query = {MPV_RENDER_PARAM_NEXT_FRAME_INFO, &info};
        assert(mpv_render_context_get_info(render, query) == 0);
        bool timed = info.target_time > 0 && info.flags == MPV_RENDER_FRAME_INFO_PRESENT;
        delay_draw = timed;
        assert(mpv_render_context_render(render, args) == 0);
        if (mpv_lwe_frame_status_v1() == LWE_FRAME_COMPLETE) {
            if (timed && !delay_draw) {
                assert(info.target_time > last_target);
                last_target = info.target_time;
                completed++;
            }
            mpv_render_context_report_swap(render);
        }
        delay_draw = false;
    }
    assert(completed == 3);
}

enum render_mode { SYNC, ASYNC, ASYNC_REJECT_LUT, ASYNC_SLOW, ASYNC_AREA };

static void render_clip(const char *clip, mpv_opengl_fbo *target, enum render_mode mode)
{
    bool reject_lut = mode == ASYNC_REJECT_LUT;
    struct allocations allocations = {.reject_lut = reject_lut};
    if (mode != SYNC) {
        assert(mpv_lwe_set_allocator_v1(reserve, release_storage, &allocations) == 0);
        assert(mpv_lwe_set_compiler_v1(compile, release_program, NULL) == 0);
    }
    mpv_handle *mpv = mpv_create();
    assert(mpv);
    assert(mpv_set_option_string(mpv, "config", "no") == 0);
    assert(mpv_set_option_string(mpv, "vo", "libmpv") == 0);
    assert(mpv_set_option_string(mpv, "audio", "no") == 0);
    assert(mpv_set_option_string(mpv, "pause", "yes") == 0);
    assert(mpv_set_option_string(mpv, "scale", "lanczos") == 0);
    assert(mpv_set_option_string(mpv, "cscale", "bilinear") == 0);
    assert(mpv_set_option_string(mpv, "dither-depth", "no") == 0);
    if (mode == ASYNC_AREA) {
        assert(mpv_set_option_string(mpv, "profile", "fast") == 0);
        assert(mpv_set_option_string(mpv, "lwe-area", "yes") == 0);
    }
    assert(mpv_initialize(mpv) == 0);

    mpv_opengl_init_params gl = {.get_proc_address = get_proc};
    mpv_render_param init[] = {
        {MPV_RENDER_PARAM_API_TYPE, (void *)MPV_RENDER_API_TYPE_OPENGL},
        {MPV_RENDER_PARAM_OPENGL_INIT_PARAMS, &gl},
        {0}
    };
    mpv_render_context *render = NULL;
    assert(mpv_render_context_create(&render, mpv, init) == 0);
    allocations.rendering = true;
    const char *load[] = {"loadfile", clip, NULL};
    assert(mpv_command(mpv, load) == 0);

    int no_block = 0;
    mpv_render_param args[] = {
        {MPV_RENDER_PARAM_OPENGL_FBO, target},
        {MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME, &no_block},
        {0}
    };
    if (mode == SYNC)
        render_scene_texture(render, args);
    else
        render_video(render, args, &allocations);
    if (mode == ASYNC_AREA) {
        // One white column in every three. A centre sample alone gives white.
        unsigned char pixel[4];
        const int scales[] = {3, 4, 1};
        for (unsigned i = 0; i < sizeof(scales) / sizeof(scales[0]); i++) {
            int scale = scales[i];
            target->w = 96 / scale;
            target->h = 60 / scale;
            render_video(render, args, &allocations);
            glBindFramebuffer(GL_FRAMEBUFFER, target->fbo);
            glReadPixels(10, 10, 1, 1, GL_RGBA, GL_UNSIGNED_BYTE, pixel);
            if (scale == 3)
                assert(pixel[0] >= 82 && pixel[0] <= 88);
            else if (scale == 4)
                // Columns 40 and 43 are white, 41 and 42 are black.
                assert(pixel[0] >= 125 && pixel[0] <= 131);
            else
                assert(pixel[0] >= 252);
        }
        assert(allocations.lut_requests == 0);
    } else if (mode != SYNC) {
        assert(allocations.lut_requests == 1);
    }
    if (mode == ASYNC_SLOW)
        slow_playback(mpv, render, args);
    assert(fences == 0);
    mpv_render_context_free(render);
    mpv_terminate_destroy(mpv);
    assert(!allocations.live);
}

int main(int argc, char **argv)
{
    assert(argc == 3);
    EGLDisplay display = eglGetDisplay(EGL_DEFAULT_DISPLAY);
    assert(display != EGL_NO_DISPLAY && eglInitialize(display, NULL, NULL));
    assert(eglBindAPI(EGL_OPENGL_API));
    EGLContext context = eglCreateContext(display, NULL, EGL_NO_CONTEXT, NULL);
    assert(context != EGL_NO_CONTEXT);
    assert(eglMakeCurrent(display, EGL_NO_SURFACE, EGL_NO_SURFACE, context));

    GLuint fbo, texture;
    glGenFramebuffers(1, &fbo);
    glGenTextures(1, &texture);
    glBindTexture(GL_TEXTURE_2D, texture);
    glTexImage2D(GL_TEXTURE_2D, 0, GL_RGBA8, 96, 64, 0, GL_RGBA, GL_UNSIGNED_BYTE, NULL);
    glBindFramebuffer(GL_FRAMEBUFFER, fbo);
    glFramebufferTexture2D(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, texture, 0);
    assert(glCheckFramebufferStatus(GL_FRAMEBUFFER) == GL_FRAMEBUFFER_COMPLETE);
    mpv_opengl_fbo target = {.fbo = fbo, .w = 96, .h = 64, .internal_format = GL_RGBA8};

    render_clip(argv[1], &target, SYNC);
    render_clip(argv[1], &target, ASYNC);
    render_clip(argv[1], &target, ASYNC_REJECT_LUT);
    render_clip(argv[1], &target, ASYNC);
    render_clip(argv[1], &target, SYNC);

    render_clip(argv[1], &target, ASYNC_SLOW);
    puts("PASS playback progresses when drawing exceeds frame duration");

    target.h = 60;
    render_clip(argv[2], &target, ASYNC_AREA);
    puts("PASS software video averages 3x and 4x reductions and restores native pixels on resize");
    glDeleteFramebuffers(1, &fbo);
    glDeleteTextures(1, &texture);
    assert(eglMakeCurrent(display, EGL_NO_SURFACE, EGL_NO_SURFACE, EGL_NO_CONTEXT));
    assert(eglDestroyContext(display, context));
    assert(eglTerminate(display));
    puts("PASS embedded FBO rendering creates no vsync fences");
    puts("PASS failed scaler LUT reservation leaves the next renderer usable");
}
