// Diagnostic-only GLEW observation; never linked into the product.
#include <GL/glew.h>
#include <cassert>
#include <dlfcn.h>
static unsigned calls;
static PFNGLCOMPILESHADERPROC compile_shader;
static PFNGLLINKPROGRAMPROC link_program;
static PFNGLCLIENTWAITSYNCPROC client_wait;
static PFNGLWAITSYNCPROC wait_sync;
static void GLAPIENTRY compile(GLuint shader) { ++calls; compile_shader(shader); }
static void GLAPIENTRY link(GLuint program) { ++calls; link_program(program); }
static GLenum GLAPIENTRY clientWait(GLsync sync, GLbitfield flags, GLuint64 timeout) {
    ++calls; return client_wait(sync, flags, timeout);
}
static void GLAPIENTRY wait(GLsync sync, GLbitfield flags, GLuint64 timeout) {
    ++calls; wait_sync(sync, flags, timeout);
}
extern "C" GLenum glewInit() {
    const auto original = reinterpret_cast<GLenum (*)()>(dlsym(RTLD_NEXT, "glewInit"));
    assert(original);
    const auto status = original();
    compile_shader = glCompileShader; link_program = glLinkProgram;
    client_wait = glClientWaitSync; wait_sync = glWaitSync;
    glCompileShader = compile; glLinkProgram = link;
    glClientWaitSync = clientWait; glWaitSync = wait;
    return status;
}
extern "C" unsigned staged_compile_wait_calls() { return calls; }
