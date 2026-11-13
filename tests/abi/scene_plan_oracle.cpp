#include "wallpaperengine/scene.h"

#include "WallpaperEngine/Render/Shaders/GLSLContext.h"
#include <GL/glew.h>
#include <GLFW/glfw3.h>
#include <nlohmann/json.hpp>

#include <cstdlib>
#include <cstring>
#include <dlfcn.h>
#include <iostream>
#include <memory>
#include <set>
#include <stdexcept>
#include <string>
#include <utility>
#include <vector>

namespace {
using WallpaperEngine::Render::Shaders::GLSLContext;
using ShaderSource = std::pair<GLenum, std::string>;
using Sources = std::multiset<ShaderSource>;

Sources* captured = nullptr;
PFNGLSHADERSOURCEPROC realShaderSource = nullptr;

void GLAPIENTRY recordShaderSource (GLuint shader, GLsizei count, const GLchar* const* strings, const GLint* lengths) {
    if (captured) {
	GLint stage = 0;
	glGetShaderiv (shader, GL_SHADER_TYPE, &stage);
	std::string source;
	for (GLsizei i = 0; i < count; ++i) {
	    if (lengths && lengths[i] >= 0) {
		source.append (strings[i], static_cast<size_t> (lengths[i]));
	    } else {
		source.append (strings[i]);
	    }
	}
	captured->emplace (static_cast<GLenum> (stage), std::move (source));
    }
    realShaderSource (shader, count, strings, lengths);
}

void check (lwe_status status, const std::string& operation) {
    if (status == LWE_OK) {
	return;
    }
    std::vector<char> error (lwe_scene_error (nullptr, 0));
    lwe_scene_error (error.data (), error.size ());
    throw std::runtime_error (operation + " returned " + std::to_string (status) + ": " + error.data ());
}

lwe_string slice (const char* value) { return { value, std::strlen (value) }; }

struct Variant {
    std::string shader;
    std::string pass;
    std::pair<std::string, std::string> sources;
};

std::vector<Variant> readPlan (const char* project, const char* assets) {
    if (glfwGetCurrentContext ()) {
	throw std::runtime_error ("Plan comparison requires no current context during CPU preparation");
    }
    const lwe_scene_plan_options options {
	.struct_size = sizeof (lwe_scene_plan_options),
	.abi_version = LWE_SCENE_PLAN_VERSION,
	.generation = 1,
	.project_directory = slice (project),
	.assets_directory = slice (assets),
    };
    lwe_scene_plan* rawPlan = nullptr;
    check (lwe_scene_plan_create (&options, &rawPlan), "Plan create");
    const auto release = [] (lwe_scene_plan* plan) { lwe_scene_plan_destroy (&plan); };
    const std::unique_ptr<lwe_scene_plan, decltype (release)> plan (rawPlan, release);
    uint32_t count = 0;
    check (lwe_scene_plan_count (plan.get (), &count), "Plan count");
    if (count == 0) {
	throw std::runtime_error ("Plan must include at least the final blit");
    }
    std::vector<Variant> variants;
    variants.reserve (count);
    for (uint32_t i = 0; i < count; ++i) {
	size_t required = 0;
	check (lwe_scene_plan_copy_variant (plan.get (), i, nullptr, 0, &required), "Plan variant size");
	std::vector<char> buffer (required);
	check (lwe_scene_plan_copy_variant (plan.get (), i, buffer.data (), buffer.size (), &required), "Plan variant copy");
	const auto json = nlohmann::json::parse (buffer.data ());
	Variant variant {
	    json.at ("shader").get<std::string> (),
	    json.at ("pass_id").get<std::string> (),
	    { json.at ("vertex").get<std::string> (), json.at ("fragment").get<std::string> () },
	};
	if (json.at ("roundtrip_required").get<bool> ()) {
	    variant.sources = GLSLContext::get ().toGlsl (variant.sources.first, variant.sources.second);
	}
	if (variant.sources.first.empty () || variant.sources.second.empty ()) {
	    throw std::runtime_error ("Plan produced empty GLSL for " + variant.shader + " (" + variant.pass + ")");
	}
	variants.push_back (std::move (variant));
    }
    return variants;
}

Sources captureScene (GLFWwindow* window, const char* project, const char* assets) {
    glfwMakeContextCurrent (window);
    const lwe_scene_options options {
	.struct_size = sizeof (lwe_scene_options),
	.abi_version = LWE_SCENE_ABI_VERSION,
	.generation = 1,
	.project_directory = slice (project),
	.assets_directory = slice (assets),
	.width = 160,
	.height = 96,
	.get_proc_address = [] (void*, const char* name) { return reinterpret_cast<void*> (glfwGetProcAddress (name)); },
    };
    Sources result;
    lwe_scene* scene = nullptr;
    captured = &result;
    const auto status = lwe_scene_create (&options, &scene);
    captured = nullptr;
    check (status, "Synchronous scene create");
    check (lwe_scene_destroy (&scene), "Synchronous scene destroy");
    glfwMakeContextCurrent (nullptr);
    return result;
}

void compare (const std::vector<Variant>& expected, Sources actual) {
    const size_t submitted = actual.size ();
    bool missing = false;
    const auto consume = [&] (const Variant& variant, GLenum stage, const std::string& source) {
	const auto it = actual.find ({ stage, source });
	if (it != actual.end ()) {
	    actual.erase (it);
	    return;
	}
	std::cerr << "Plan-only " << (stage == GL_VERTEX_SHADER ? "vertex" : "fragment") << " shader: "
		  << variant.shader << " (" << variant.pass << ")\n";
	missing = true;
    };
    for (const auto& variant : expected) {
	consume (variant, GL_VERTEX_SHADER, variant.sources.first);
	consume (variant, GL_FRAGMENT_SHADER, variant.sources.second);
    }
    if (missing || !actual.empty ()) {
	throw std::runtime_error (
	    "Expected " + std::to_string (expected.size () * 2) + " stages, submitted " + std::to_string (submitted)
	    + ", with " + std::to_string (actual.size ()) + " unmatched submissions"
	);
    }
}

struct Glfw {
    Glfw () {
	const char* platform = std::getenv ("LWE_TEST_GL_PLATFORM");
	if (platform) {
#if GLFW_VERSION_MAJOR > 3 || (GLFW_VERSION_MAJOR == 3 && GLFW_VERSION_MINOR >= 4)
	    if (std::strcmp (platform, "x11") == 0) {
		glfwInitHint (GLFW_PLATFORM, GLFW_PLATFORM_X11);
	    } else if (std::strcmp (platform, "wayland") == 0) {
		glfwInitHint (GLFW_PLATFORM, GLFW_PLATFORM_WAYLAND);
	    } else {
		throw std::runtime_error ("Invalid LWE_TEST_GL_PLATFORM");
	    }
#else
	    throw std::runtime_error ("LWE_TEST_GL_PLATFORM requires GLFW 3.4 or newer");
#endif
	}
	if (!glfwInit ()) {
	    throw std::runtime_error ("GLFW initialization failed");
	}
    }
    ~Glfw () { glfwTerminate (); }
};
} // namespace

// The synchronous ABI reloads the dispatch table on every scene creation.
extern "C" GLenum GLEWAPIENTRY glewInit () {
    static const auto initialize = reinterpret_cast<decltype (&glewInit)> (dlsym (RTLD_NEXT, "glewInit"));
    if (!initialize) {
	std::cerr << "Could not resolve glewInit for the GL oracle\n";
	return GLEW_ERROR_NO_GL_VERSION;
    }
    const auto result = initialize ();
    if ((result == GLEW_OK || result == GLEW_ERROR_NO_GLX_DISPLAY) && glShaderSource && glGetShaderiv) {
	realShaderSource = glShaderSource;
	glShaderSource = recordShaderSource;
    }
    return result;
}

int main (int argc, char** argv) {
    if (argc < 3 || argc % 2 == 0) {
	std::cerr << "Usage: " << argv[0] << " PROJECT_DIR ASSETS_DIR [PROJECT_DIR ASSETS_DIR ...]\n";
	return 1;
    }
    const char* project = argv[1];
    try {
	const Glfw glfw;
	glfwWindowHint (GLFW_VISIBLE, GLFW_FALSE);
	glfwWindowHint (GLFW_CONTEXT_VERSION_MAJOR, 3);
	glfwWindowHint (GLFW_CONTEXT_VERSION_MINOR, 3);
	auto* window = glfwCreateWindow (160, 96, "Scene shader oracle", nullptr, nullptr);
	if (!window) {
	    throw std::runtime_error ("Could not create OpenGL 3.3 context");
	}
	for (int i = 1; i < argc; i += 2) {
	    project = argv[i];
	    const auto plan = readPlan (project, argv[i + 1]);
	    compare (plan, captureScene (window, project, argv[i + 1]));
	    std::cout << project << ": matched " << plan.size () * 2 << " shader source submissions\n";
	}
    } catch (const std::exception& error) {
	std::cerr << project << ": " << error.what () << '\n';
	return 1;
    }
}
