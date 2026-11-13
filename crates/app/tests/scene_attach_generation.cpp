// Preloaded only by the live scene_attach_generation test.
#include <GL/glew.h>
#include <cassert>
#include <dlfcn.h>
#include <utility>

using Hook = void (*)(void*);
struct Counts {
    unsigned created;
    unsigned deleted;
    unsigned beforeHook;
};
static thread_local Hook hook;
static thread_local void* userdata;
static thread_local bool observing;
static thread_local bool firstFramebuffer;
static thread_local unsigned attachesUntilHook;
static thread_local Counts counts;
static PFNGLGENFRAMEBUFFERSPROC originalGen;
static PFNGLDELETEFRAMEBUFFERSPROC originalDelete;

static void GLAPIENTRY generate(GLsizei count, GLuint* names) {
    // This runs during renderer construction, after native consumes the plan.
    if (std::exchange(firstFramebuffer, false) && hook && --attachesUntilHook == 0) {
        const auto notify = std::exchange(hook, nullptr);
        counts.beforeHook = counts.created;
        notify(userdata);
    }
    originalGen(count, names);
    if (observing) {
        counts.created += count;
    }
}

static void GLAPIENTRY remove(GLsizei count, const GLuint* names) {
    originalDelete(count, names);
    if (observing) {
        counts.deleted += count;
    }
}

extern "C" GLenum glewInit() {
    const auto init = reinterpret_cast<GLenum (*)()>(dlsym(RTLD_NEXT, "glewInit"));
    assert(init);
    const auto status = init();
    firstFramebuffer = true;
    if (glGenFramebuffers && glGenFramebuffers != generate) {
        originalGen = glGenFramebuffers;
        glGenFramebuffers = generate;
    }
    if (glDeleteFramebuffers && glDeleteFramebuffers != remove) {
        originalDelete = glDeleteFramebuffers;
        glDeleteFramebuffers = remove;
    }
    return status;
}

extern "C" void lwe_test_observe_attach(unsigned attach, Hook notify, void* data) {
    assert(attach > 0);
    hook = notify;
    userdata = data;
    attachesUntilHook = attach;
    firstFramebuffer = false;
    counts = {};
    observing = true;
}

extern "C" Counts lwe_test_end_attach() {
    observing = false;
    hook = nullptr;
    userdata = nullptr;
    return counts;
}
