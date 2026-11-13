// GL name observers mirrored from scene_lifecycle.cpp; this manual host is independent.
#pragma once
#define GLEW_NO_GLU
#include <GL/glew.h>
#include <array>
#include <cassert>
#include <dlfcn.h>
#include <unordered_set>
namespace {
enum class GLObject { Buffer, VertexArray, Texture, Framebuffer, Shader, Program, Count };
constexpr std::array names { "buffer", "vertex array", "texture", "framebuffer", "shader", "program" };
using IDs = std::unordered_set<GLuint>;
std::array<IDs, static_cast<size_t> (GLObject::Count)> live;
std::array<IDs, static_cast<size_t> (GLObject::Count)> used;
bool tracking = false;

size_t index (GLObject object) { return static_cast<size_t> (object); }

template <typename T> T resolveNext (const char* name) {
    auto function = reinterpret_cast<T> (dlsym (RTLD_NEXT, name));
    assert (function);
    return function;
}

void created (GLObject object, GLuint name) {
    if (tracking && name) {
	assert (live[index (object)].insert (name).second);
	used[index (object)].insert (name);
    }
}

void deleted (GLObject object, GLuint name) {
    if (tracking && name) {
	assert (live[index (object)].erase (name) == 1);
    }
}

void recordCreated (GLObject object, GLsizei count, const GLuint* ids) {
    for (GLsizei i = 0; i < count; ++i) {
	created (object, ids[i]);
    }
}

void recordDeleted (GLObject object, GLsizei count, const GLuint* ids) {
    for (GLsizei i = 0; i < count; ++i) {
	deleted (object, ids[i]);
    }
}

#define TRACK_GLEW_NAMES(kind, plural, TYPE)                                                                           \
    PFNGLGEN##TYPE##PROC realGen##plural;                                                                              \
    PFNGLDELETE##TYPE##PROC realDelete##plural;                                                                        \
    void GLAPIENTRY trackGen##plural (GLsizei count, GLuint* ids) {                                                    \
	realGen##plural (count, ids);                                                                                  \
	recordCreated (GLObject::kind, count, ids);                                                                    \
    }                                                                                                                  \
    void GLAPIENTRY trackDelete##plural (GLsizei count, const GLuint* ids) {                                           \
	realDelete##plural (count, ids);                                                                               \
	recordDeleted (GLObject::kind, count, ids);                                                                    \
    }

TRACK_GLEW_NAMES (Buffer, Buffers, BUFFERS)
TRACK_GLEW_NAMES (VertexArray, VertexArrays, VERTEXARRAYS)
TRACK_GLEW_NAMES (Framebuffer, Framebuffers, FRAMEBUFFERS)
#undef TRACK_GLEW_NAMES

PFNGLCREATESHADERPROC realCreateShader;
PFNGLDELETESHADERPROC realDeleteShader;
PFNGLCREATEPROGRAMPROC realCreateProgram;
PFNGLDELETEPROGRAMPROC realDeleteProgram;

GLuint GLAPIENTRY trackCreateShader (GLenum kind) {
    const GLuint id = realCreateShader (kind);
    created (GLObject::Shader, id);
    return id;
}
void GLAPIENTRY trackDeleteShader (GLuint id) {
    realDeleteShader (id);
    deleted (GLObject::Shader, id);
}
GLuint GLAPIENTRY trackCreateProgram () {
    const GLuint id = realCreateProgram ();
    created (GLObject::Program, id);
    return id;
}
void GLAPIENTRY trackDeleteProgram (GLuint id) {
    realDeleteProgram (id);
    deleted (GLObject::Program, id);
}
}

// The renderer initializes GLEW on every create. Reinstall the observers after each initialization.
extern "C" GLenum GLEWAPIENTRY glewInit () {
    const auto realInit = resolveNext<decltype (&glewInit)> ("glewInit");
    const GLenum result = realInit ();
#define INSTALL_TRACKER(function)                                                                                      \
    real##function = gl##function;                                                                                     \
    gl##function = track##function;
    INSTALL_TRACKER (GenBuffers)
    INSTALL_TRACKER (DeleteBuffers)
    INSTALL_TRACKER (GenVertexArrays)
    INSTALL_TRACKER (DeleteVertexArrays)
    INSTALL_TRACKER (GenFramebuffers)
    INSTALL_TRACKER (DeleteFramebuffers)
    INSTALL_TRACKER (CreateShader)
    INSTALL_TRACKER (DeleteShader)
    INSTALL_TRACKER (CreateProgram)
    INSTALL_TRACKER (DeleteProgram)
#undef INSTALL_TRACKER
    return result;
}

// These two core functions are linked directly, outside the GLEW dispatch table.
extern "C" void GLAPIENTRY glGenTextures (GLsizei count, GLuint* ids) {
    static const auto generate = resolveNext<decltype (&glGenTextures)> ("glGenTextures");
    generate (count, ids);
    recordCreated (GLObject::Texture, count, ids);
}
extern "C" void GLAPIENTRY glDeleteTextures (GLsizei count, const GLuint* ids) {
    static const auto release = resolveNext<decltype (&glDeleteTextures)> ("glDeleteTextures");
    release (count, ids);
    recordDeleted (GLObject::Texture, count, ids);
}

