#include "wallpaperengine/scene.h"
#include <GL/glew.h>
#include <GLFW/glfw3.h>
#include <nlohmann/json.hpp>

#include <algorithm>
#include <array>
#include <cassert>
#include <cstdlib>
#include <cstring>
#include <dlfcn.h>
#include <exception>
#include <filesystem>
#include <fstream>
#include <future>
#include <iostream>
#include <stdexcept>
#include <string>
#include <thread>
#include <unistd.h>
#include <vector>

namespace {
constexpr uint64_t generation = 42, group = 1234;
bool observing = false, simulateIncomplete = false;
unsigned compilationCalls = 0, waitCalls = 0;
PFNGLGETPROGRAMIVPROC realGetProgramiv;
PFNGLCOMPILESHADERPROC realCompile;
PFNGLLINKPROGRAMPROC realLink;
PFNGLCLIENTWAITSYNCPROC realClientWait;
PFNGLWAITSYNCPROC realWait;
void GLAPIENTRY observeGetProgramiv (GLuint program, GLenum name, GLint* value) {
    if (simulateIncomplete && name == GL_COMPLETION_STATUS_KHR) {
	*value = GL_FALSE;
	return;
    }
    realGetProgramiv (program, name, value);
}
void GLAPIENTRY observeCompile (GLuint shader) {
    if (observing) {
	++compilationCalls;
    }
    realCompile (shader);
}
void GLAPIENTRY observeLink (GLuint program) {
    if (observing) {
	++compilationCalls;
    }
    realLink (program);
}
GLenum GLAPIENTRY observeClientWait (GLsync sync, GLbitfield flags, GLuint64 timeout) {
    if (observing) {
	++waitCalls;
    }
    return realClientWait (sync, flags, timeout);
}
void GLAPIENTRY observeWait (GLsync sync, GLbitfield flags, GLuint64 timeout) {
    if (observing) {
	++waitCalls;
    }
    realWait (sync, flags, timeout);
}
lwe_string slice (const std::string& s) { return { s.data (), s.size () }; }
void ok (lwe_status status, const char* what) {
    if (status != LWE_OK) {
	char error[1024];
	lwe_scene_error (error, sizeof (error));
	throw std::runtime_error (std::string (what) + ": " + std::to_string (status) + " " + error);
    }
}
void expect (bool condition, const char* message) {
    if (!condition) {
	throw std::runtime_error (message);
    }
}

struct TempFixture {
    std::filesystem::path path;
    explicit TempFixture (const char* source) {
	auto pattern = (std::filesystem::temp_directory_path () / "lwe-attach-XXXXXX").string ();
	std::vector<char> buffer (pattern.begin (), pattern.end ());
	buffer.push_back ('\0');
	const char* created = mkdtemp (buffer.data ());
	if (!created) {
	    throw std::runtime_error ("mkdtemp failed");
	}
	path = created;
	std::filesystem::copy (
	    source, path, std::filesystem::copy_options::recursive | std::filesystem::copy_options::overwrite_existing
	);
	// Keep the geometry/texture fixture, but make each session's frame time observable
	// through a shared program uniform. Expected pixels at t=.25 and .75 are independent.
	auto readJson = [] (const auto& file) {
	    std::ifstream input (file);
	    return nlohmann::json::parse (input);
	};
	auto project = readJson (path / "project.json");
	auto scene = readJson (path / "scene.json");
	project["general"]["properties"] = { { "blend", { { "type", "slider" }, { "value", 0 } } },
					     { "alpha", { { "type", "slider" }, { "value", 1 } } } };
	scene["objects"][0]["colorBlendMode"] = { { "value", 0 }, { "user", "blend" } };
	scene["objects"][0]["alpha"] = { { "value", 1.0 }, { "user", "alpha" } };
	std::ofstream (path / "project.json") << project.dump ();
	std::ofstream (path / "scene.json") << scene.dump ();
	std::ofstream out (path / "shaders/rectangle.frag");
	out << "uniform float g_Time;\nuniform float g_Alpha;\nvoid main() { gl_FragColor = vec4(g_Time * "
	       "g_Alpha, 0.0, 0.0, 1.0); }\n";
	if (!out) {
	    throw std::runtime_error ("fixture shader write failed");
	}
    }
    ~TempFixture () {
	std::error_code error;
	std::filesystem::remove_all (path, error);
    }
};

lwe_scene_plan* makePlan (const std::string& path, const std::string& assets = {}) {
    lwe_scene_plan_options options {};
    options.struct_size = sizeof (options);
    options.abi_version = LWE_SCENE_PLAN_VERSION;
    options.generation = generation;
    options.project_directory = slice (path);
    options.assets_directory = slice (assets.empty () ? path : assets);
    lwe_scene_plan* plan = nullptr;
    ok (lwe_scene_plan_create (&options, &plan), "plan");
    return plan;
}
std::string planJson (lwe_scene_plan* plan, uint32_t i) {
    size_t size = 0;
    ok (lwe_scene_plan_copy_variant (plan, i, nullptr, 0, &size), "plan size");
    std::vector<char> buf (size);
    ok (lwe_scene_plan_copy_variant (plan, i, buf.data (), buf.size (), &size), "plan copy");
    return buf.data ();
}
std::string conversionJson (lwe_scene_plan* plan, uint32_t i) {
    lwe_shader_conversion* conversion = nullptr;
    ok (lwe_scene_plan_convert (plan, i, &conversion), "convert");
    size_t size = 0;
    ok (lwe_shader_conversion_copy (conversion, nullptr, 0, &size), "conversion size");
    expect (size > 2, "conversion copy has no content");
    char shortBuffer[2] = { 'x', 'y' };
    size_t needed = 0;
    expect (
	lwe_shader_conversion_copy (conversion, shortBuffer, sizeof (shortBuffer), &needed) == LWE_BUFFER_TOO_SMALL
	    && needed == size && shortBuffer[0] == 'x' && shortBuffer[1] == 'y',
	"short conversion copy changed buffer"
    );
    std::vector<char> buf (size);
    ok (lwe_shader_conversion_copy (conversion, buf.data (), buf.size (), &size), "conversion copy");
    ok (lwe_shader_conversion_destroy (&conversion), "conversion destroy");
    return buf.data ();
}
struct Program {
    std::string pass, variant, conversion, vertex, fragment, gpuReflection;
    GLuint id = 0;
    lwe_completed_program record () const {
	lwe_completed_program r {};
	r.struct_size = sizeof (r);
	r.program = id;
	r.generation = generation;
	r.share_group = group;
	r.pass_id = slice (pass);
	r.variant_id = slice (variant);
	r.conversion_json = slice (conversion);
	r.program_reflection_json = slice (gpuReflection);
	return r;
    }
};
std::vector<Program> convert (lwe_scene_plan* plan) {
    expect (!glfwGetCurrentContext (), "CPU conversion requires no current context in this test");
    uint32_t count = 0;
    ok (lwe_scene_plan_count (plan, &count), "count");
    expect (count >= 2, "fixture must contain both blit and material programs");
    auto one = std::async (std::launch::async, [plan] { return conversionJson (plan, 0); });
    auto two = std::async (std::launch::async, [plan] { return conversionJson (plan, 0); });
    expect (one.get () == two.get (), "concurrent CPU conversions differ");
    size_t identitySize = 0;
    ok (lwe_shader_compiler_identity (nullptr, 0, &identitySize), "compiler identity size");
    std::vector<char> identity (identitySize);
    ok (lwe_shader_compiler_identity (identity.data (), identity.size (), &identitySize), "compiler identity");
    expect (identitySize > 1, "empty compiler identity");
    std::vector<Program> result;
    for (uint32_t i = 0; i < count; ++i) {
	auto v = nlohmann::json::parse (planJson (plan, i));
	auto json = conversionJson (plan, i);
	auto c = nlohmann::json::parse (json);
	expect (
	    c.at ("compiler_identity") == identity.data () && c.at ("variant_id") == v.at ("variant_id"),
	    "conversion identity mismatch"
	);
	result.push_back ({ v.at ("pass_id"), v.at ("variant_id"), json, c.at ("vertex"), c.at ("fragment") });
    }
    return result;
}
GLuint compile (GLenum type, const std::string& source) {
    GLuint shader = glCreateShader (type);
    const char* ptr = source.c_str ();
    glShaderSource (shader, 1, &ptr, nullptr);
    glCompileShader (shader);
    GLint success = 0;
    glGetShaderiv (shader, GL_COMPILE_STATUS, &success);
    if (!success) {
	char info[4096] {};
	glGetShaderInfoLog (shader, sizeof (info), nullptr, info);
	throw std::runtime_error (info);
    }
    return shader;
}
std::string gpuReflection (GLuint program) {
    auto result = nlohmann::json::array ();
    for (bool uniform : { true, false }) {
	GLint count = 0, maxLength = 0;
	glGetProgramiv (program, uniform ? GL_ACTIVE_UNIFORMS : GL_ACTIVE_ATTRIBUTES, &count);
	glGetProgramiv (program, uniform ? GL_ACTIVE_UNIFORM_MAX_LENGTH : GL_ACTIVE_ATTRIBUTE_MAX_LENGTH, &maxLength);
	std::vector<char> name (std::max (maxLength, 1));
	for (GLint i = 0; i < count; ++i) {
	    GLsizei length = 0;
	    GLint size = 0;
	    GLenum type = 0;
	    if (uniform) {
		glGetActiveUniform (program, i, name.size (), &length, &size, &type, name.data ());
	    } else {
		glGetActiveAttrib (program, i, name.size (), &length, &size, &type, name.data ());
	    }
	    GLint location
		= uniform ? glGetUniformLocation (program, name.data ()) : glGetAttribLocation (program, name.data ());
	    result.push_back (
		{ { "storage", uniform ? "uniform" : "attribute" },
		  { "name", std::string (name.data (), length) },
		  { "gl_type", type },
		  { "array_size", size },
		  { "location", location } }
	    );
	}
    }
    return result.dump ();
}
void prepare (std::vector<Program>& programs, GLFWwindow* worker, bool alternateOutput = false) {
    std::exception_ptr failure;
    std::thread thread ([&] {
	try {
	    glfwMakeContextCurrent (worker);
	    for (auto& p : programs) {
		GLuint v = compile (GL_VERTEX_SHADER, p.vertex), f = compile (GL_FRAGMENT_SHADER, p.fragment);
		p.id = glCreateProgram ();
		glAttachShader (p.id, v);
		glAttachShader (p.id, f);
		if (alternateOutput) {
		    glBindFragDataLocation (p.id, 1, "out_FragColor");
		}
		glLinkProgram (p.id);
		GLint success = 0;
		glGetProgramiv (p.id, GL_LINK_STATUS, &success);
		if (!success) {
		    char info[4096] {};
		    glGetProgramInfoLog (p.id, sizeof (info), nullptr, info);
		    throw std::runtime_error (info);
		}
		p.gpuReflection = gpuReflection (p.id);
		glDetachShader (p.id, v);
		glDetachShader (p.id, f);
		glDeleteShader (v);
		glDeleteShader (f);
	    }
	    GLsync sync = glFenceSync (GL_SYNC_GPU_COMMANDS_COMPLETE, 0);
	    expect (sync, "fence creation");
	    glFlush ();
	    GLenum result = glClientWaitSync (sync, GL_SYNC_FLUSH_COMMANDS_BIT, 5000000000ULL);
	    glDeleteSync (sync);
	    expect (
		result == GL_ALREADY_SIGNALED || result == GL_CONDITION_SATISFIED, "worker sync failed or timed out"
	    );
	    glfwMakeContextCurrent (nullptr);
	} catch (...) {
	    failure = std::current_exception ();
	    glfwMakeContextCurrent (nullptr);
	}
    });
    thread.join ();
    if (failure) {
	std::rethrow_exception (failure);
    }
}
std::vector<lwe_completed_program> records (const std::vector<Program>& programs) {
    std::vector<lwe_completed_program> out;
    for (const auto& p : programs) {
	out.push_back (p.record ());
    }
    return out;
}
lwe_scene_program_set* prepareSet (const lwe_scene_plan* plan, const std::vector<lwe_completed_program>& programs) {
    auto* current = glfwGetCurrentContext ();
    glfwMakeContextCurrent (nullptr);
    expect (!glfwGetCurrentContext (), "CPU program-set preparation requires no GL context");
    lwe_scene_program_set* set = nullptr;
    const auto status = lwe_scene_program_set_prepare (plan, group, programs.data (), programs.size (), &set);
    glfwMakeContextCurrent (current);
    ok (status, "CPU program-set prepare");
    expect (set, "program-set preparation returned null");
    return set;
}
lwe_scene_attach_options options (const lwe_scene_program_set* set) {
    lwe_scene_attach_options o {};
    o.struct_size = sizeof (o);
    o.abi_version = LWE_SCENE_ATTACH_VERSION;
    o.share_group = group;
    o.program_set = set;
    o.scene.struct_size = sizeof (o.scene);
    o.scene.abi_version = LWE_SCENE_ABI_VERSION;
    o.scene.generation = generation;
    o.scene.width = 160;
    o.scene.height = 96;
    o.scene.get_proc_address
	= [] (void*, const char* name) { return reinterpret_cast<void*> (glfwGetProcAddress (name)); };
    return o;
}
void mustRejectCPU (
    const std::string& path, const std::vector<lwe_completed_program>& programs, const char* label,
    lwe_status expected = -1
) {
    auto* plan = makePlan (path);
    auto* current = glfwGetCurrentContext ();
    glfwMakeContextCurrent (nullptr);
    lwe_scene_program_set* set = reinterpret_cast<lwe_scene_program_set*> (1);
    const auto status = lwe_scene_program_set_prepare (plan, group, programs.data (), programs.size (), &set);
    glfwMakeContextCurrent (current);
    if (status == LWE_OK || set || (expected >= 0 && status != expected)) {
	throw std::runtime_error (std::string ("unexpected CPU result for ") + label + ": " + std::to_string (status));
    }
    expect (lwe_scene_error (nullptr, 0) > 1, "failure should explain itself");
    ok (lwe_scene_plan_destroy (&plan), "failed plan destroy");
}
void mustRejectGL (
    const std::string& path, const std::vector<lwe_completed_program>& programs, const char* label,
    lwe_status expected = -1, bool staleScene = false
) {
    auto* plan = makePlan (path);
    auto* set = prepareSet (plan, programs);
    auto opt = options (set);
    if (staleScene) {
	++opt.scene.generation;
    }
    lwe_scene* scene = reinterpret_cast<lwe_scene*> (1);
    const auto status = lwe_scene_attach (&plan, &opt, &scene);
    if (status == LWE_OK || scene || (expected >= 0 && status != expected)) {
	throw std::runtime_error (std::string ("unexpected GL result for ") + label + ": " + std::to_string (status));
    }
    expect (lwe_scene_error (nullptr, 0) > 1, "failure should explain itself");
    ok (lwe_scene_program_set_destroy (&set), "failed set destroy");
    ok (lwe_scene_plan_destroy (&plan), "failed plan destroy");
}
void mustRejectEither (const std::string& path, const std::vector<lwe_completed_program>& programs, const char* label) {
    auto* plan = makePlan (path);
    auto* current = glfwGetCurrentContext ();
    glfwMakeContextCurrent (nullptr);
    lwe_scene_program_set* set = nullptr;
    auto status = lwe_scene_program_set_prepare (plan, group, programs.data (), programs.size (), &set);
    glfwMakeContextCurrent (current);
    lwe_scene* scene = nullptr;
    if (status == LWE_OK) {
	auto opt = options (set);
	status = lwe_scene_attach (&plan, &opt, &scene);
    }
    if (status == LWE_OK || scene) {
	throw std::runtime_error (std::string ("accepted ") + label);
    }
    expect (lwe_scene_error (nullptr, 0) > 1, "failure should explain itself");
    ok (lwe_scene_program_set_destroy (&set), "failed set destroy");
    ok (lwe_scene_plan_destroy (&plan), "failed plan destroy");
}
std::array<unsigned char, 4> draw (lwe_scene* scene, GLuint framebuffer, float time) {
    lwe_scene_update update {};
    update.struct_size = sizeof (update);
    update.generation = generation;
    update.time = time;
    ok (lwe_scene_update_frame (scene, &update), "update");
    lwe_scene_target target { sizeof (target), framebuffer, 0 };
    ok (lwe_scene_render (scene, &target), "render");
    glBindFramebuffer (GL_FRAMEBUFFER, framebuffer);
    std::array<unsigned char, 4> pixel {};
    glReadPixels (80, 48, 1, 1, GL_RGBA, GL_UNSIGNED_BYTE, pixel.data ());
    return pixel;
}
}
extern "C" void GLAPIENTRY glFinish () {
    static auto finish = reinterpret_cast<decltype (&glFinish)> (dlsym (RTLD_NEXT, "glFinish"));
    if (observing) {
	++waitCalls;
    }
    if (!finish) {
	std::terminate ();
    }
    finish ();
}
extern "C" GLenum GLEWAPIENTRY glewInit () {
    static auto init = reinterpret_cast<decltype (&glewInit)> (dlsym (RTLD_NEXT, "glewInit"));
    if (!init) {
	return GLEW_ERROR_NO_GL_VERSION;
    }
    auto result = init ();
    if (result == GLEW_OK || result == GLEW_ERROR_NO_GLX_DISPLAY) {
	if (glGetProgramiv != observeGetProgramiv) {
	    realGetProgramiv = glGetProgramiv;
	}
	if (glCompileShader != observeCompile) {
	    realCompile = glCompileShader;
	}
	if (glLinkProgram != observeLink) {
	    realLink = glLinkProgram;
	}
	if (glClientWaitSync != observeClientWait) {
	    realClientWait = glClientWaitSync;
	}
	if (glWaitSync != observeWait) {
	    realWait = glWaitSync;
	}
	glGetProgramiv = observeGetProgramiv;
	glCompileShader = observeCompile;
	glLinkProgram = observeLink;
	glClientWaitSync = observeClientWait;
	glWaitSync = observeWait;
    }
    return result;
}
int main (int argc, char** argv) {
    try {
	expect (argc >= 2 && argc % 2 == 0, "usage: scene-abi-attach AUTHORED_SIZE_FIXTURE [PROJECT ASSETS]...");
	const char* platform = std::getenv ("LWE_TEST_GL_PLATFORM");
#if GLFW_VERSION_MAJOR > 3 || (GLFW_VERSION_MAJOR == 3 && GLFW_VERSION_MINOR >= 4)
	if (platform) {
	    expect (!std::strcmp (platform, "x11") || !std::strcmp (platform, "wayland"), "invalid platform");
	    glfwInitHint (GLFW_PLATFORM, !std::strcmp (platform, "x11") ? GLFW_PLATFORM_X11 : GLFW_PLATFORM_WAYLAND);
	}
#else
	expect (!platform, "explicit platform requires GLFW >= 3.4");
#endif
	expect (glfwInit (), "glfwInit failed");
	glfwWindowHint (GLFW_VISIBLE, GLFW_FALSE);
	glfwWindowHint (GLFW_CONTEXT_VERSION_MAJOR, 3);
	glfwWindowHint (GLFW_CONTEXT_VERSION_MINOR, 3);
	auto* render = glfwCreateWindow (160, 96, "render", nullptr, nullptr);
	expect (render, "render context");
	auto* worker = glfwCreateWindow (1, 1, "worker", nullptr, render);
	expect (worker, "shared worker context");
	glfwMakeContextCurrent (render);
	glewExperimental = GL_TRUE;
	auto status = glewInit ();
	expect (status == GLEW_OK || status == GLEW_ERROR_NO_GLX_DISPLAY, "glewInit");
	std::cout << "GL renderer=" << glGetString (GL_RENDERER) << " version=" << glGetString (GL_VERSION) << '\n';
	GLuint fbo, texture;
	glGenFramebuffers (1, &fbo);
	glGenTextures (1, &texture);
	glBindTexture (GL_TEXTURE_2D, texture);
	glTexImage2D (GL_TEXTURE_2D, 0, GL_RGBA8, 160, 96, 0, GL_RGBA, GL_UNSIGNED_BYTE, nullptr);
	glBindFramebuffer (GL_FRAMEBUFFER, fbo);
	glFramebufferTexture2D (GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, texture, 0);
	expect (glCheckFramebufferStatus (GL_FRAMEBUFFER) == GL_FRAMEBUFFER_COMPLETE, "FBO incomplete");
	glfwMakeContextCurrent (nullptr);
	TempFixture fixture (argv[1]);
	auto path = fixture.path.string ();
	auto* firstPlan = makePlan (path);
	auto programs = convert (firstPlan);
	prepare (programs, worker);
	auto alternateOutput = std::vector<Program> { programs.front () };
	alternateOutput[0].id = 0;
	prepare (alternateOutput, worker, true);
	auto inputs = records (programs);
	auto* firstSet = prepareSet (firstPlan, inputs);
	auto opt = options (firstSet);
	glfwMakeContextCurrent (render);
	GLuint unlinked = glCreateProgram ();
	observing = true;
	{
	    auto* otherPlan = makePlan (path);
	    lwe_scene* wrongScene = nullptr;
	    expect (
		lwe_scene_attach (&otherPlan, &opt, &wrongScene) != LWE_OK && !wrongScene,
		"program set bound to another plan must be rejected"
	    );
	    ok (lwe_scene_plan_destroy (&otherPlan), "other plan destroy");
	}
	{
	    auto missing = inputs;
	    missing.pop_back ();
	    mustRejectCPU (path, missing, "missing program");
	}
	{
	    auto duplicated = inputs;
	    duplicated[1] = duplicated[0];
	    mustRejectCPU (path, duplicated, "duplicate pass");
	}
	{
	    auto extra = inputs;
	    extra.push_back (extra.front ());
	    mustRejectCPU (path, extra, "extra program");
	}
	{
	    auto wrong = inputs;
	    ++wrong[0].generation;
	    mustRejectCPU (path, wrong, "stale generation", LWE_STALE_GENERATION);
	}
	{
	    auto wrong = inputs;
	    ++wrong[0].share_group;
	    mustRejectCPU (path, wrong, "different share group");
	}
	{
	    auto wrong = inputs;
	    wrong[0].program = 0;
	    mustRejectCPU (path, wrong, "invalid program");
	}
	{
	    auto wrong = inputs;
	    wrong[0].program = unlinked;
	    mustRejectGL (path, wrong, "unlinked program");
	}
	if (GLEW_KHR_parallel_shader_compile || GLEW_ARB_parallel_shader_compile) {
	    simulateIncomplete = true;
	    mustRejectGL (path, inputs, "incomplete program");
	    simulateIncomplete = false;
	} else {
	    std::cout << "parallel shader compile unavailable: pending-status branch not exercised\n";
	}
	mustRejectGL (path, inputs, "stale scene generation", LWE_STALE_GENERATION, true);
	{
	    auto wrong = inputs;
	    std::string other = "object/unknown";
	    wrong[0].pass_id = slice (other);
	    mustRejectCPU (path, wrong, "unexpected pass");
	}
	{
	    auto wrong = inputs;
	    std::string other (64, '0');
	    wrong[0].variant_id = slice (other);
	    mustRejectCPU (path, wrong, "wrong variant");
	}
	{
	    auto wrong = inputs;
	    wrong[0].program = programs[1].id;
	    mustRejectGL (path, wrong, "mismatched reflection");
	}
	{
	    auto wrong = inputs;
	    wrong[0].program = alternateOutput[0].id;
	    wrong[0].program_reflection_json = slice (alternateOutput[0].gpuReflection);
	    mustRejectGL (path, wrong, "fragment output location");
	}
	for (const std::string storage : { "uniform", "attribute" }) {
	    const auto original = nlohmann::json::parse (programs[0].gpuReflection);
	    auto found = std::find_if (original.begin (), original.end (), [&] (const auto& entry) {
		return entry.at ("storage") == storage;
	    });
	    expect (found != original.end (), "blit fixture lacks expected active GPU reflection");
	    const auto index = std::distance (original.begin (), found);
	    for (const std::string mutation : { "missing", "extra", "type", "array" }) {
		auto altered = original;
		if (mutation == "missing") {
		    altered.erase (index);
		} else if (mutation == "extra") {
		    auto entry = *found;
		    entry["name"] = "not_a_real_connection";
		    altered.push_back (entry);
		} else if (mutation == "type") {
		    altered[index]["gl_type"] = GL_INT;
		} else {
		    altered[index]["array_size"] = altered[index]["array_size"].get<int> () + 1;
		}
		auto json = altered.dump ();
		auto wrong = inputs;
		wrong[0].program_reflection_json = slice (json);
		mustRejectEither (path, wrong, ("GPU " + storage + " " + mutation).c_str ());
	    }
	}
	{
	    auto wrong = inputs;
	    auto metadata = nlohmann::json::parse (programs[0].conversion);
	    metadata["vertex"] = metadata["vertex"].get<std::string> () + "\n// altered";
	    auto corrupted = metadata.dump ();
	    wrong[0].conversion_json = slice (corrupted);
	    mustRejectCPU (path, wrong, "corrupted converted source");
	}
	{
	    auto wrong = inputs;
	    auto metadata = nlohmann::json::parse (programs[0].conversion);
	    metadata["connection_id"] = std::string (64, '0');
	    auto corrupted = metadata.dump ();
	    wrong[0].conversion_json = slice (corrupted);
	    mustRejectCPU (path, wrong, "corrupted reflection signature");
	}
	for (const auto& p : programs) {
	    expect (glIsProgram (p.id), "failed attach deleted borrowed program");
	}
	{
	    TempFixture scripted (argv[1]);
	    auto scenePath = scripted.path / "scene.json";
	    std::ifstream in (scenePath);
	    auto scriptScene = nlohmann::json::parse (in);
	    in.close ();
	    scriptScene["objects"][0]["colorBlendMode"]["script"] = "export function update(value) { return 1; }";
	    std::ofstream (scenePath) << scriptScene.dump ();
	    auto* plan = makePlan (scripted.path.string ());
	    auto* set = prepareSet (plan, inputs);
	    auto scriptOptions = options (set);
	    lwe_scene* scriptSceneHandle = nullptr;
	    auto result = lwe_scene_attach (&plan, &scriptOptions, &scriptSceneHandle);
	    char error[1024] {};
	    lwe_scene_error (error, sizeof (error));
	    expect (
		result != LWE_OK && !scriptSceneHandle && std::string (error).find ("SceneScript") != std::string::npos,
		"dynamic shader selector must fail with an explicit SceneScript error"
	    );
	    ok (lwe_scene_program_set_destroy (&set), "scripted set destroy");
	    ok (lwe_scene_plan_destroy (&plan), "scripted plan destroy");
	    for (const auto& p : programs) {
		expect (glIsProgram (p.id), "scripted attach deleted borrowed program");
	    }
	}
	{
	    TempFixture noFont (argv[1]);
	    auto scenePath = noFont.path / "scene.json";
	    std::ifstream in (scenePath);
	    auto value = nlohmann::json::parse (in);
	    in.close ();
	    value["objects"].push_back (
		{ { "id", 42 },
		  { "name", "unavailable font" },
		  { "text", "F" },
		  { "font", "materials/fonts/missing-font.ttf" },
		  { "pointsize", 16 },
		  { "origin", "10 10 0" } }
	    );
	    std::ofstream (scenePath) << value.dump ();
	    auto* plan = makePlan (noFont.path.string ());
	    uint32_t count = 0;
	    ok (lwe_scene_plan_count (plan, &count), "missing font count");
	    if (count == inputs.size ()) {
		auto* set = prepareSet (plan, inputs);
		auto noFontOptions = options (set);
		lwe_scene* scene = nullptr;
		ok (lwe_scene_attach (&plan, &noFontOptions, &scene), "unavailable font attach");
		ok (lwe_scene_program_set_destroy (&set), "unavailable font set destroy");
		draw (scene, fbo, .25f);
		ok (lwe_scene_destroy (&scene), "unavailable font destroy");
	    } else {
		std::cout << "system fallback font available: unavailable-font skip case not exercised\n";
	    }
	    ok (lwe_scene_plan_destroy (&plan), "unavailable font plan destroy");
	}
	// Force a failure after validation, while constructing the renderer. Programs
	// accepted before the missing texture is noticed still belong to the host.
	auto* failedPlan = makePlan (path);
	auto* failedSet = prepareSet (failedPlan, inputs);
	auto failedOptions = options (failedSet);
	const auto texturePath = fixture.path / "materials/rectangle.tex";
	const auto hiddenTexture = fixture.path / "materials/rectangle.tex.hidden";
	std::filesystem::rename (texturePath, hiddenTexture);
	lwe_scene* failed = nullptr;
	const auto failedStatus = lwe_scene_attach (&failedPlan, &failedOptions, &failed);
	std::filesystem::rename (hiddenTexture, texturePath);
	expect (failedStatus != LWE_OK && !failed, "missing asset must fail attach");
	ok (lwe_scene_program_set_destroy (&failedSet), "partial failure set destroy");
	ok (lwe_scene_plan_destroy (&failedPlan), "partial failure plan destroy");
	for (const auto& p : programs) {
	    expect (glIsProgram (p.id), "partial attach deleted borrowed program");
	}
	auto* secondPlan = makePlan (path);
	lwe_scene_program_set* secondSet = nullptr;
	{
	    auto transientPrograms = programs;
	    auto transientRecords = records (transientPrograms);
	    secondSet = prepareSet (secondPlan, transientRecords);
	} // Caller-owned inputs need not survive preparation.
	auto secondOptions = options (secondSet);
	lwe_scene *first = nullptr, *second = nullptr;
	// Prepared shader and model assets must come from the plan after parsing.
	std::filesystem::rename (fixture.path / "shaders", fixture.path / "shaders.hidden");
	std::filesystem::rename (fixture.path / "models", fixture.path / "models.hidden");
	const auto animated = std::find_if (programs.begin (), programs.end (), [] (const Program& p) {
	    return glGetUniformLocation (p.id, "g_Time") >= 0;
	});
	expect (animated != programs.end (), "fixture has no active g_Time uniform");
	const GLint timeLocation = glGetUniformLocation (animated->id, "g_Time");
	GLfloat initialTime = -1.0f, restoredTime = -2.0f;
	glGetUniformfv (animated->id, timeLocation, &initialTime);
	ok (lwe_scene_attach (&firstPlan, &opt, &first), "first attach");
	expect (!firstPlan, "attach must consume plan");
	draw (first, fbo, .25f);
	glGetUniformfv (animated->id, timeLocation, &restoredTime);
	expect (restoredTime == initialTime, "drawing changed the borrowed program's initial uniform state");
	ok (lwe_scene_attach (&secondPlan, &secondOptions, &second), "second attach");
	expect (!secondPlan, "attach must consume plan");
	ok (lwe_scene_program_set_destroy (&firstSet), "first set destroy");
	ok (lwe_scene_program_set_destroy (&secondSet), "second set destroy");
	std::filesystem::rename (fixture.path / "shaders.hidden", fixture.path / "shaders");
	std::filesystem::rename (fixture.path / "models.hidden", fixture.path / "models");
	auto a = draw (first, fbo, .25f);
	auto b = draw (second, fbo, .75f);
	auto again = draw (first, fbo, .25f);
	expect (
	    a[0] >= 62 && a[0] <= 65 && b[0] >= 190 && b[0] <= 193 && again == a,
	    "shared program uniform leaked between sessions"
	);
	const std::string blend = "blend", alpha = "alpha", one = "1", half = "0.5";
	expect (
	    lwe_scene_set_property (first, slice (blend), slice (one)) == LWE_REPREPARATION_REQUIRED,
	    "variant-changing property must require preparation"
	);
	expect (draw (first, fbo, .25f) == a, "rejected variant property changed current scene");
	ok (lwe_scene_set_property (first, slice (alpha), slice (half)), "uniform-only property");
	const auto changed = draw (first, fbo, .25f);
	std::cout << "uniform alpha pixels before=" << int (a[0]) << "," << int (a[1]) << "," << int (a[2]) << ","
		  << int (a[3]) << " after=" << int (changed[0]) << "," << int (changed[1]) << "," << int (changed[2])
		  << "," << int (changed[3]) << '\n';
	expect (
	    changed[0] >= 30 && changed[0] <= 33 && a[0] >= 62 && a[0] <= 65,
	    "uniform property did not affect first scene"
	);
	expect (draw (second, fbo, .75f) == b, "property leaked between sessions");
	ok (lwe_scene_resize (first, 160, 96), "resize");
	ok (lwe_scene_stop (first), "stop first");
	expect (draw (second, fbo, .75f) == b, "second scene failed after first stopped");
	ok (lwe_scene_destroy (&first), "destroy first");
	ok (lwe_scene_destroy (&second), "destroy second");
	expect (compilationCalls == 0 && waitCalls == 0, "render thread compiled, linked or waited");
	observing = false;
	glDeleteProgram (unlinked);
	glDeleteProgram (alternateOutput[0].id);
	for (const auto& p : programs) {
	    expect (glIsProgram (p.id), "scene destroyed borrowed program");
	    glDeleteProgram (p.id);
	}
	for (int i = 2; i < argc; i += 2) {
	    glfwMakeContextCurrent (nullptr);
	    auto* plan = makePlan (argv[i], argv[i + 1]);
	    auto variants = convert (plan);
	    prepare (variants, worker);
	    auto inputSet = records (variants);
	    auto* set = prepareSet (plan, inputSet);
	    auto attach = options (set);
	    glfwMakeContextCurrent (render);
	    observing = true;
	    lwe_scene* scene = nullptr;
	    ok (lwe_scene_attach (&plan, &attach, &scene), "additional fixture attach");
	    expect (!plan, "additional fixture plan not consumed");
	    ok (lwe_scene_program_set_destroy (&set), "additional fixture set destroy");
	    draw (scene, fbo, .25f);
	    ok (lwe_scene_resize (scene, 80, 48), "additional fixture resize");
	    draw (scene, fbo, .75f);
	    ok (lwe_scene_stop (scene), "additional fixture stop");
	    ok (lwe_scene_destroy (&scene), "additional fixture destroy");
	    expect (compilationCalls == 0 && waitCalls == 0, "additional fixture compiled, linked or waited");
	    observing = false;
	    for (const auto& p : variants) {
		expect (glIsProgram (p.id), "additional fixture deleted borrowed program");
		glDeleteProgram (p.id);
	    }
	    std::cout << "attached and drew " << argv[i] << ": " << variants.size () << " programs\n";
	}
	glDeleteFramebuffers (1, &fbo);
	glDeleteTextures (1, &texture);
	glfwDestroyWindow (worker);
	glfwDestroyWindow (render);
	glfwTerminate ();
	std::cout << "shared completed programs: reject invalid sets, isolate uniforms, retain ownership, "
		     "compile/link/wait calls=0\n";
	return 0;
    } catch (const std::exception& e) {
	std::cerr << "scene attach: " << e.what () << '\n';
	return 1;
    }
}
