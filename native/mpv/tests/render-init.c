#include <assert.h>
#include <signal.h>
#include <stdio.h>
#include <string.h>
#include <sys/wait.h>
#include <unistd.h>

#include "mpv/lwe_async.h"
#include "mpv/render_gl.h"

static int compile(void *userdata, const char *vertex, const char *fragment,
                   const char *compute, const char *const *attributes,
                   size_t count, unsigned *program, uint64_t *lease)
{
    (void)userdata; (void)vertex; (void)fragment; (void)compute;
    (void)attributes; (void)count; (void)program; (void)lease;
    assert(0 && "initialization must not request a program");
    return LWE_COMPILE_FAILED;
}

static void release(void *userdata, uint64_t id)
{
    (void)userdata; (void)id;
    assert(0 && "initialization received no lease");
}

static uint64_t reserve(void *userdata, uint32_t kind, uint64_t bytes)
{
    (void)userdata; (void)kind; (void)bytes;
    assert(0 && "invalid initialization must not reserve storage");
    return 0;
}

static unsigned error;

static unsigned get_error(void)
{
    unsigned result = error;
    error = 0;
    return result;
}

static const char *get_string(unsigned name)
{
    (void)name;
    error = 0x0507u; // Context loss reported while reading GL_VERSION.
    return NULL;
}

static void *get_proc(void *unused, const char *name)
{
    (void)unused;
    if (strcmp(name, "glGetError") == 0)
        return get_error;
    if (strcmp(name, "glGetString") == 0)
        return get_string;
    return NULL;
}

int main(void)
{
    assert(mpv_lwe_async_abi_version() == 1);
    assert(mpv_lwe_frame_status_v1() == LWE_FRAME_NO_FRAME);

    // Invalid allocator-only registration is consumed on this GL create.
    mpv_handle *handle = mpv_create();
    assert(handle && mpv_initialize(handle) == 0);
    mpv_render_param params[] = {
        {MPV_RENDER_PARAM_API_TYPE, (void *)MPV_RENDER_API_TYPE_OPENGL},
        {MPV_RENDER_PARAM_INVALID, NULL},
    };
    mpv_render_context *renderer = NULL;
    assert(mpv_lwe_set_allocator_v1(reserve, release, NULL) == 0);
    assert(mpv_render_context_create(&renderer, handle, params) ==
           MPV_ERROR_INVALID_PARAMETER);
    assert(!renderer);
    mpv_terminate_destroy(handle);

    // Use a child process so an observed context loss can abort immediately.
    pid_t pid = fork();
    assert(pid >= 0);
    if (!pid) {
        mpv_handle *child = mpv_create();
        assert(child && mpv_initialize(child) == 0);
        mpv_opengl_init_params gl = {.get_proc_address = get_proc};
        mpv_render_param gl_params[] = {
            {MPV_RENDER_PARAM_API_TYPE, (void *)MPV_RENDER_API_TYPE_OPENGL},
            {MPV_RENDER_PARAM_OPENGL_INIT_PARAMS, &gl},
            {MPV_RENDER_PARAM_INVALID, NULL},
        };
        assert(mpv_lwe_set_compiler_v1(compile, release, NULL) == 0);
        mpv_render_context_create(&renderer, child, gl_params);
        _exit(1);
    }
    int status;
    assert(waitpid(pid, &status, 0) == pid);
    assert(WIFSIGNALED(status) && WTERMSIG(status) == SIGABRT);
    puts("PASS linked ABI and fatal OpenGL context loss during loader failure");
}
