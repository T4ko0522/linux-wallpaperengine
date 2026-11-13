// Diagnostic-only interposition. Build separately; never linked into the product.
#ifdef NDEBUG
#error "GL observer requires assertions"
#endif
#include <atomic>
#define GLEW_NO_GLU
#include <GL/glew.h>
#define glewInit observer_glew_init
#include "../../../tests/abi/hotplug_gl_tracking.h"
#undef glewInit
static std::atomic_uint init_calls {0};
extern "C" GLenum glewInit() { ++init_calls; return observer_glew_init(); }
extern "C" unsigned diagnostic_init_calls() { return init_calls.load(); }
extern "C" void diagnostic_begin() {
    for (auto& ids : live) { assert(ids.empty()); }
    for (auto& ids : used) { ids.clear(); }
    tracking = true;
}
extern "C" unsigned diagnostic_live() {
    unsigned count = 0;
    for (const auto& ids : live) count += ids.size();
    return count;
}
extern "C" unsigned diagnostic_used() {
    unsigned count = 0;
    for (const auto& ids : used) count += ids.size();
    return count;
}
extern "C" unsigned diagnostic_remaining() {
    unsigned count = 0;
    for (GLuint id : used[index(GLObject::Buffer)]) count += glIsBuffer(id) != 0;
    for (GLuint id : used[index(GLObject::VertexArray)]) count += glIsVertexArray(id) != 0;
    for (GLuint id : used[index(GLObject::Texture)]) count += glIsTexture(id) != 0;
    for (GLuint id : used[index(GLObject::Framebuffer)]) count += glIsFramebuffer(id) != 0;
    for (GLuint id : used[index(GLObject::Shader)]) count += glIsShader(id) != 0;
    for (GLuint id : used[index(GLObject::Program)]) count += glIsProgram(id) != 0;
    return count;
}
extern "C" void diagnostic_end() { tracking = false; }
// A second GLEW initialization would replace these installed observers.
extern "C" unsigned diagnostic_dispatch_intact() {
    return glGenBuffers == trackGenBuffers && glDeleteBuffers == trackDeleteBuffers
        && glGenVertexArrays == trackGenVertexArrays && glDeleteVertexArrays == trackDeleteVertexArrays
        && glGenFramebuffers == trackGenFramebuffers && glDeleteFramebuffers == trackDeleteFramebuffers
        && glCreateShader == trackCreateShader && glDeleteShader == trackDeleteShader
        && glCreateProgram == trackCreateProgram && glDeleteProgram == trackDeleteProgram;
}


extern "C" unsigned diagnostic_kinds() {
    unsigned count = 0;
    for (const auto& ids : used) count += !ids.empty();
    return count;
}

// Diagnostic-only process isolation: production GLPlayer sets config=no, so a
// temporary mpv.conf cannot disable clipboard access. Set this before initialize.
#include <mpv/client.h>
#include <cstdio>
#include <cstring>
extern "C" int mpv_initialize(mpv_handle* handle) {
    const int configured = mpv_set_option_string(handle, "clipboard-backends", "");
    if (configured < 0) return configured; // never initialize with clipboard enabled
    const auto initialize = resolveNext<decltype(&mpv_initialize)>("mpv_initialize");
    const int initialized = initialize(handle);
    if (initialized < 0) return initialized;
    char* backends = mpv_get_property_string(handle, "options/clipboard-backends");
    const bool disabled = backends && backends[0] == '\0';
    mpv_free(backends);
    assert(disabled);
    std::fprintf(stderr, "diagnostic: clipboard-backends verified empty before video playback\n");
    return initialized;
}
