#include "hotplug_gl_tracking.h"
#include "hotplug_state.h"
#include "wallpaperengine/scene.h"
#include <EGL/egl.h>
#include <EGL/eglext.h>
#include <wayland-client.h>
#include <algorithm>
#include <cerrno>
#include <chrono>
#include <cstdio>
#include <cstring>
#include <map>
#include <memory>
#include <poll.h>
#include <stdexcept>
#include <string>

namespace {
using Clock = std::chrono::steady_clock;
const auto epoch = Clock::now();
void log(const char* event, uint64_t generation = 0) {
    const auto ms = std::chrono::duration_cast<std::chrono::milliseconds>(Clock::now() - epoch).count();
    std::printf("t_ms=%lld generation=%llu %s\n", static_cast<long long>(ms),
                static_cast<unsigned long long>(generation), event);
    std::fflush(stdout);
}
void require(bool value, const char* message) {
    if (!value) throw std::runtime_error(message);
}
void check(lwe_status status, lwe_status expected = LWE_OK) {
    if (status != expected) {
        char error[1024];
        lwe_scene_error(error, sizeof(error));
        throw std::runtime_error("ABI status=" + std::to_string(status) + " expected=" +
                                 std::to_string(expected) + " " + error);
    }
}
void* resolveGL(void*, const char* name) { return reinterpret_cast<void*>(eglGetProcAddress(name)); }
lwe_string slice(const char* s) { return {s, std::strlen(s)}; }

struct Session {
    EGLDisplay display;
    EGLContext context = EGL_NO_CONTEXT;
    GLuint framebuffer = 0, texture = 0;
    lwe_scene* scene = nullptr;
    uint64_t generation;
    Session(EGLDisplay d, uint64_t g, const char* fixture) : display(d), generation(g) {
        EGLConfig config;
        EGLint count;
        const EGLint attributes[] = {EGL_SURFACE_TYPE, EGL_WINDOW_BIT, EGL_RENDERABLE_TYPE,
                                     EGL_OPENGL_BIT, EGL_RED_SIZE, 8, EGL_GREEN_SIZE, 8,
                                     EGL_BLUE_SIZE, 8, EGL_NONE};
        require(eglChooseConfig(display, attributes, &config, 1, &count) && count, "No EGL GL config");
        const EGLint contextAttributes[] = {EGL_CONTEXT_MAJOR_VERSION, 3, EGL_CONTEXT_MINOR_VERSION, 3,
            EGL_CONTEXT_OPENGL_PROFILE_MASK, EGL_CONTEXT_OPENGL_CORE_PROFILE_BIT, EGL_NONE};
        context = eglCreateContext(display, config, EGL_NO_CONTEXT, contextAttributes);
        require(context != EGL_NO_CONTEXT, "eglCreateContext failed");
        current();
        log("context_created_surfaceless", generation);
        glewExperimental = GL_TRUE;
        const auto result = glewInit();
        require(result == GLEW_OK || result == GLEW_ERROR_NO_GLX_DISPLAY, "glewInit failed");
        glGetError();
        std::printf("renderer=%s version=%s\n", glGetString(GL_RENDERER), glGetString(GL_VERSION));
        glGenFramebuffers(1, &framebuffer);
        glGenTextures(1, &texture);
        glBindTexture(GL_TEXTURE_2D, texture);
        glTexImage2D(GL_TEXTURE_2D, 0, GL_RGBA8, 160, 96, 0, GL_RGBA, GL_UNSIGNED_BYTE, nullptr);
        glBindFramebuffer(GL_FRAMEBUFFER, framebuffer);
        glFramebufferTexture2D(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, texture, 0);
        require(glCheckFramebufferStatus(GL_FRAMEBUFFER) == GL_FRAMEBUFFER_COMPLETE, "Host FBO incomplete");
        lwe_scene_options options{};
        options.struct_size = sizeof(options);
        options.abi_version = LWE_SCENE_ABI_VERSION;
        options.generation = generation;
        options.project_directory = slice(fixture);
        options.assets_directory = slice(fixture);
        options.width = 160;
        options.height = 96;
        options.get_proc_address = resolveGL;
        tracking = true;
        check(lwe_scene_create(&options, &scene));
        log("scene_created_audio_disabled", generation);
        draw();
    }
    void current() {
        require(eglMakeCurrent(display, EGL_NO_SURFACE, EGL_NO_SURFACE, context), "Surfaceless current failed");
        require(eglGetCurrentContext() == context && eglGetCurrentDisplay() == display, "Wrong current context");
    }
    void draw() {
        current();
        lwe_scene_update update{};
        update.struct_size = sizeof(update);
        update.generation = generation;
        check(lwe_scene_update_frame(scene, &update));
        const lwe_scene_target target{sizeof(target), framebuffer, 0};
        check(lwe_scene_render(scene, &target));
        glBindFramebuffer(GL_FRAMEBUFFER, framebuffer);
        unsigned char pixel[4];
        glReadPixels(80, 48, 1, 1, GL_RGBA, GL_UNSIGNED_BYTE, pixel);
        require(pixel[0] == 224 && pixel[1] == 80 && pixel[2] == 32 && pixel[3] == 255,
                "authored-size center pixel mismatch");
        require(glGetError() == GL_NO_ERROR, "GL error after draw");
        log("fixture_pixel=224,80,32,255", generation);
    }
    void stop() {
        current();
        check(lwe_scene_stop(scene));
        log("scene_stop_ok", generation);
        const std::array<GLboolean (GLAPIENTRY*)(GLuint), names.size()> exists{
            glIsBuffer, glIsVertexArray, glIsTexture, glIsFramebuffer, glIsShader, glIsProgram};
        for (size_t kind = 0; kind < names.size(); ++kind) {
            require(!used[kind].empty(), "GL observer did not see expected resource kind");
            require(live[kind].empty(), "Scene GL resources retained after stop");
            for (const auto id : used[kind]) require(!exists[kind](id), "Deleted GL resource still alive");
            used[kind].clear();
        }
        require(glIsFramebuffer(framebuffer) && glIsTexture(texture), "Borrowed host resources deleted");
        require(glGetError() == GL_NO_ERROR, "GL error during release check");
        log("scene_gl_live=0 borrowed_fbo_alive=1 borrowed_texture_alive=1", generation);
        lwe_scene_update update{};
        update.struct_size = sizeof(update);
        update.generation = generation;
        check(lwe_scene_update_frame(scene, &update), LWE_STOPPED);
        log("stopped_update_rejected", generation);
        check(lwe_scene_destroy(&scene));
        require(!scene, "Destroy did not clear handle");
        log("scene_destroy_ok no_more_calls_to_old_handle", generation);
        tracking = false;
        glDeleteFramebuffers(1, &framebuffer);
        glDeleteTextures(1, &texture);
        require(!glIsFramebuffer(framebuffer) && !glIsTexture(texture), "Host GL resources retained");
        framebuffer = texture = 0;
        log("host_fbo_texture_deleted", generation);
        require(eglMakeCurrent(display, EGL_NO_SURFACE, EGL_NO_SURFACE, EGL_NO_CONTEXT), "Unbind failed");
        require(eglDestroyContext(display, context), "Context destroy failed");
        context = EGL_NO_CONTEXT;
        log("context_destroyed", generation);
    }
};

struct Output { uint32_t id; wl_output* proxy; };
struct Registry {
    HotplugState state;
    std::map<uint32_t, Output> outputs;
    static void geometry(void*, wl_output*, int32_t, int32_t, int32_t, int32_t, int32_t,
                         const char*, const char*, int32_t) {}
    static void mode(void*, wl_output*, uint32_t, int32_t, int32_t, int32_t) {}
    static void done(void*, wl_output*) {}
    static void scale(void*, wl_output*, int32_t) {}
    static void name(void* data, wl_output*, const char* name) {
        const auto* output = static_cast<Output*>(data);
        log(("output_name id=" + std::to_string(output->id) + " name=" + name).c_str());
    }
    static void description(void*, wl_output*, const char*) {}
    static void add(void* data, wl_registry* registry, uint32_t id, const char* interface, uint32_t version) {
        if (std::strcmp(interface, wl_output_interface.name)) return;
        auto& self = *static_cast<Registry*>(data);
        auto* proxy = static_cast<wl_output*>(wl_registry_bind(registry, id, &wl_output_interface, std::min(version, 4u)));
        auto [entry, inserted] = self.outputs.emplace(id, Output{id, proxy});
        (void)inserted;
        static const wl_output_listener listener{geometry, mode, done, scale, name, description};
        wl_output_add_listener(proxy, &listener, &entry->second);
        self.state.add(id);
        log(("real_registry_add id=" + std::to_string(id) + " count=" + std::to_string(self.state.count())).c_str());
    }
    static void remove(void* data, wl_registry*, uint32_t id) {
        auto& self = *static_cast<Registry*>(data);
        auto it = self.outputs.find(id);
        if (it == self.outputs.end()) return;
        wl_output_destroy(it->second.proxy);
        self.outputs.erase(it);
        self.state.remove(id);
        log(("real_registry_remove id=" + std::to_string(id) + " count=" + std::to_string(self.state.count())).c_str());
    }
};

// Finite dispatch waits also cover the initial sync; compositor loss is always a failure.
bool pump(wl_display* display, Clock::time_point deadline) {
    while (wl_display_prepare_read(display) != 0)
        require(wl_display_dispatch_pending(display) >= 0, "Wayland dispatch failed");
    const int flushed = wl_display_flush(display);
    if (flushed < 0 && errno != EAGAIN) {
        wl_display_cancel_read(display);
        throw std::runtime_error("Wayland flush failed");
    }
    const auto remaining = std::chrono::duration_cast<std::chrono::milliseconds>(deadline - Clock::now()).count();
    pollfd fd{wl_display_get_fd(display), static_cast<short>(POLLIN | (flushed < 0 ? POLLOUT : 0)), 0};
    const int result = poll(&fd, 1, static_cast<int>(std::clamp<int64_t>(remaining, 0, 250)));
    if (result < 0 || (fd.revents & (POLLERR | POLLHUP | POLLNVAL))) {
        wl_display_cancel_read(display);
        throw std::runtime_error("Wayland connection/poll failed");
    }
    if (fd.revents & POLLIN) require(wl_display_read_events(display) >= 0, "Wayland read failed");
    else wl_display_cancel_read(display);
    require(wl_display_dispatch_pending(display) >= 0, "Wayland dispatch failed");
    return Clock::now() < deadline;
}
void roundtrip(wl_display* display, Clock::time_point deadline) {
    bool done = false;
    auto* callback = wl_display_sync(display);
    require(callback, "Wayland sync failed");
    static const wl_callback_listener listener{[](void* data, wl_callback*, uint32_t) {
        *static_cast<bool*>(data) = true;
    }};
    wl_callback_add_listener(callback, &listener, &done);
    while (!done) {
        if (!pump(display, deadline) && !done) {
            wl_callback_destroy(callback);
            throw std::runtime_error("Initial enumeration timeout (incomplete)");
        }
    }
    wl_callback_destroy(callback);
}
}

int main(int argc, char** argv) {
    try {
        require(argc == 4 && (!std::strcmp(argv[1], "--preflight") || !std::strcmp(argv[1], "--observe")),
                "Usage: scene-abi-hotplug --preflight|--observe authored-size-directory timeout-seconds");
        const bool preflight = !std::strcmp(argv[1], "--preflight");
        size_t parsed;
        const int seconds = std::stoi(argv[3], &parsed);
        require(parsed == std::strlen(argv[3]) && seconds > 0 && seconds <= 3600, "Timeout must be 1..3600 seconds");
        const auto deadline = Clock::now() + std::chrono::seconds(seconds);
        log(preflight ? "mode=preflight real_hotplug_not_tested" : "mode=observe real_registry_events_required");
        auto* display = wl_display_connect(nullptr);
        require(display, "Cannot connect native Wayland display");
        Registry registry;
        auto* proxy = wl_display_get_registry(display);
        static const wl_registry_listener listener{Registry::add, Registry::remove};
        wl_registry_add_listener(proxy, &listener, &registry);
        roundtrip(display, deadline);
        roundtrip(display, deadline); // Receive names for outputs bound during the first roundtrip.
        registry.state.initialized();
        log(("initial_outputs=" + std::to_string(registry.state.count())).c_str());
        log("egl_initialization_begin");
        EGLDisplay egl = eglGetPlatformDisplay(EGL_PLATFORM_WAYLAND_KHR, display, nullptr);
        require(egl != EGL_NO_DISPLAY && eglInitialize(egl, nullptr, nullptr), "Wayland EGL initialize failed");
        const char* extensions = eglQueryString(egl, EGL_EXTENSIONS);
        require(extensions && std::strstr(extensions, "EGL_KHR_surfaceless_context"), "Surfaceless context unsupported");
        require(eglBindAPI(EGL_OPENGL_API), "EGL OpenGL API unavailable");
        std::unique_ptr<Session> session;
        uint64_t generation = 0;
        HotplugSequence sequence;
        bool timedOut = false;
        do {
            for (auto action : registry.state.take()) {
                if (action == HotplugAction::Start) {
                    require(!session, "Unexpected existing session");
                    session = std::make_unique<Session>(egl, ++generation, argv[2]);
                    sequence.observed(HotplugAction::Start, generation);
                } else if (action == HotplugAction::Partial) {
                    require(bool(session), "Partial removal without session");
                    session->draw();
                    log("partial_removal_session_retained", generation);
                    sequence.observed(HotplugAction::Partial, generation);
                } else {
                    require(bool(session), "Last removal without session");
                    log("last_output_lost", generation);
                    session->stop();
                    session.reset();
                    sequence.observed(HotplugAction::Stop, generation);
                }
            }
            if (sequence.invalid()) {
                log("INCOMPLETE out_of_order_hotplug_sequence", generation);
                break;
            }
            if (preflight || sequence.complete()) break;
            if (!pump(display, deadline)) { timedOut = true; break; }
        } while (true);
        const bool success = !timedOut && Clock::now() < deadline && (preflight ? bool(session) : sequence.complete());
        if (session) {
            log("host_exit_cleanup_not_hotplug", generation);
            session->stop();
            session.reset();
        }
        require(eglTerminate(egl), "EGL terminate failed");
        for (auto& [id, output] : registry.outputs) wl_output_destroy(output.proxy);
        wl_registry_destroy(proxy);
        wl_display_disconnect(display);
        if (!success) {
            log("INCOMPLETE missing_initial_output_or_required_hotplug_sequence_or_timeout");
            return 2;
        }
        log(preflight ? "PASS preflight_only real_hotplug_unverified" : "PASS real_partial_last_loss_reconnect");
        return 0;
    } catch (const std::exception& error) {
        std::fprintf(stderr, "FAIL (no lifecycle success claimed): %s EGL_error=0x%x\n", error.what(), eglGetError());
        return 1;
    }
}
