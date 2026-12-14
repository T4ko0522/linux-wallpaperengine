#include "wallpaperengine/scene.h"
#include "WallpaperEngine/Render/Evaluation/FrameExchange.h"
#include "WallpaperEngine/Render/Planning/BorrowedPrograms.h"
#include "WallpaperEngine/Render/Planning/Connections.h"
#include "WallpaperEngine/Render/Planning/ConvertedShader.h"
#include "WallpaperEngine/Render/Planning/ScenePlan.h"
#include "WallpaperEngine/Render/Planning/VariantId.h"
#include "WallpaperEngine/Render/Shaders/ShaderUnit.h"

#include "WallpaperEngine/Assets/SceneAssets.h"
#include "WallpaperEngine/Audio/Drivers/ManagedAudioDriver.h"
#include "WallpaperEngine/Audio/Drivers/Recorders/PulseAudioPlaybackRecorder.h"
#include "WallpaperEngine/Audio/Drivers/SDLAudioDriver.h"
#include "WallpaperEngine/Data/Dumpers/StringPrinter.h"
#include "WallpaperEngine/Data/Model/Property.h"
#include "WallpaperEngine/Data/Parsers/ProjectParser.h"
#include "WallpaperEngine/Logging/Log.h"
#include "WallpaperEngine/Render/Objects/CRenderable.h"
#include "WallpaperEngine/Render/Wallpapers/CScene.h"

#include <algorithm>
#include <atomic>
#include <cmath>
#include <cstring>
#include <limits>
#include <mutex>
#include <set>
#include <stdexcept>
#include <thread>
#include <type_traits>

using namespace WallpaperEngine;

namespace {
thread_local char lastError[1024] = {};
struct Failure {
    lwe_status status;
    const char* message;
};
struct EvaluationGuard {
    bool& active;
    explicit EvaluationGuard (bool& value) : active (value) { active = true; }
    ~EvaluationGuard () { active = false; }
};
void require (bool condition, const char* message) {
    if (!condition) {
	throw Failure { LWE_INVALID_ARGUMENT, message };
    }
}
std::string copyString (lwe_string value) {
    require (value.data || value.size == 0, "null string data");
    require (value.size <= 1024 * 1024, "string exceeds 1 MiB");
    if (!value.size) {
	return {};
    }
    require (std::memchr (value.data, 0, value.size) == nullptr, "embedded NUL in string");
    return { value.data, value.size };
}
Render::RenderSettings debugSettings (const lwe_scene_debug_options& debug) {
    constexpr uint32_t knownFlags = LWE_DEBUG_BASE_ONLY | LWE_DEBUG_NO_SOLID_FINAL | LWE_DEBUG_PASS_LOG
	| LWE_DEBUG_OBJECT_FILTER | LWE_DEBUG_DUMP_STRUCTURE;
    require ((debug.flags & ~knownFlags) == 0, "unknown render debug flags");
    require (
	debug.skip_object_count <= LWE_SCENE_PLAN_MAX_INPUT_BYTES / sizeof (int32_t)
	    && debug.skip_effect_count <= LWE_SCENE_PLAN_MAX_INPUT_BYTES / sizeof (int32_t) - debug.skip_object_count
	    && (debug.skip_objects || !debug.skip_object_count) && (debug.skip_effects || !debug.skip_effect_count),
	"invalid render debug filters"
    );
    Render::RenderSettings settings;
    settings.debug.baseOnly = (debug.flags & LWE_DEBUG_BASE_ONLY) != 0;
    settings.debug.noSolidFinal = (debug.flags & LWE_DEBUG_NO_SOLID_FINAL) != 0;
    settings.debug.passLog = (debug.flags & LWE_DEBUG_PASS_LOG) != 0;
    if (debug.flags & LWE_DEBUG_OBJECT_FILTER) {
	settings.debug.objectFilter = debug.object_id;
    }
    if (debug.skip_object_count) {
	settings.debug.skipObjects.assign (debug.skip_objects, debug.skip_objects + debug.skip_object_count);
    }
    if (debug.skip_effect_count) {
	settings.debug.skipEffects.assign (debug.skip_effects, debug.skip_effects + debug.skip_effect_count);
    }
    return settings;
}
void enablePassLog () {
    static std::once_flag configured;
    std::call_once (configured, [] { sLog.addOutput (&std::cerr); });
}
void dimensions (uint32_t width, uint32_t height) {
    require (width > 0 && height > 0 && width <= INT32_MAX && height <= INT32_MAX, "invalid dimensions");
}
void validateRenderSettings (const lwe_scene_options& options) {
    require (
	options.disable_particles <= 1 && options.disable_mouse_trails <= 1 && options.disable_parallax <= 1
	    && options.limit_scene_buffers <= 1,
	"invalid render settings"
    );
}
void clockValues (float time, int64_t unixTimeMs) {
    require (
	std::isfinite (time) && time >= 0 && unixTimeMs >= -8640000000000000LL && unixTimeMs <= 8640000000000000LL,
	"invalid clock values"
    );
}
void currentContext () { require (glGetString (GL_VERSION) != nullptr, "a current OpenGL context is required"); }
template <class F> lwe_status boundary (F&& action) noexcept {
    try {
	action ();
	lastError[0] = 0;
	return LWE_OK;
    } catch (const Failure& error) {
	std::snprintf (lastError, sizeof (lastError), "%s", error.message);
	return error.status;
    } catch (const std::exception& error) {
	std::snprintf (lastError, sizeof (lastError), "%s", error.what ());
	return LWE_FAILED;
    } catch (...) {
	std::snprintf (lastError, sizeof (lastError), "%s", "unknown C++ exception");
	return LWE_FAILED;
    }
}
template <class Parse> auto parseProperty (const char* message, Parse&& parse) {
    try {
	return parse ();
    } catch (const std::invalid_argument&) {
	throw Failure { LWE_INVALID_ARGUMENT, message };
    } catch (const std::out_of_range&) {
	throw Failure { LWE_INVALID_ARGUMENT, message };
    }
}

template <class T> T propertyNumber (const std::string& text, const char* message) {
    std::size_t consumed = 0;
    const T value = parseProperty (message, [&] {
	if constexpr (std::is_same_v<T, float>) {
	    return std::stof (text, &consumed);
	} else {
	    return std::stoi (text, &consumed);
	}
    });
    require (consumed == text.size () && std::isfinite (value), message);
    return value;
}

bool fitsPropertyInt (float value) {
    // DynamicValue stores both the float and its conversion to int.
    return static_cast<double> (value) >= std::numeric_limits<int>::min ()
	&& static_cast<double> (value) <= std::numeric_limits<int>::max ();
}

Data::Model::Color propertyColor (const std::string& text) {
    constexpr auto message = "invalid color value";
    if (!text.starts_with ('#')) {
	// Match ColorBuilder's numeric interpretation, but validate every component before it parses them.
	const bool floating = text.find ('.') != std::string::npos;
	std::size_t start = 0;
	unsigned components = 0;
	for (;;) {
	    const auto end = text.find_first_of (" ,", start);
	    const auto component = text.substr (start, end - start);
	    require (++components <= 4, message);
	    if (floating) {
		propertyNumber<float> (component, message);
	    } else {
		propertyNumber<int> (component, message);
	    }
	    if (end == std::string::npos) {
		break;
	    }
	    start = end + 1;
	}
	require (components >= 3, message);
    }
    const auto color = parseProperty (message, [&] { return Data::Builders::ColorBuilder::parse (text); });
    require (fitsPropertyInt (255.0f * color.r), message);
    return color;
}

using PropertyValue = std::variant<std::string, float, bool, Data::Model::Color>;

PropertyValue prepareProperty (const Data::Model::Property& property, std::string text) {
    using namespace Data::Model;
    if (const auto* combo = dynamic_cast<const PropertyCombo*> (&property)) {
	require (combo->accepts (text), "unknown combo option");
    } else if (property.is<PropertySlider> ()) {
	const auto value = propertyNumber<float> (text, "invalid slider value");
	require (fitsPropertyInt (value), "slider value is out of range");
	return value;
    } else if (property.is<PropertyBoolean> ()) {
	require (text == "true" || text == "false" || text == "1" || text == "0", "invalid boolean value");
	return text == "true" || text == "1";
    } else if (property.is<PropertyColor> ()) {
	return propertyColor (text);
    }
    return text;
}

void applyProperty (Data::Model::Property& property, const PropertyValue& value) {
    std::visit (
	[&] (const auto& input) { property.update (input, Data::Model::DynamicValue::UpdateSource::User); }, value
    );
}

void updateProperty (Data::Model::Property& property, std::string text) {
    applyProperty (property, prepareProperty (property, std::move (text)));
}

class SnapshotMedia final : public Media::MediaSource {
public:
    void update () override { }
    void publish (MediaInfo info) { publishMediaInfo (std::move (info)); }
};
}

// CPU plan owns its media adapter at a stable address before constructing VFS.
// Destruction reverses plan -> project/VFS -> media; no live renderer is shared.
struct lwe_scene_plan {
    inline static std::atomic<uint64_t> nextIdentity { 1 };
    const uint64_t identity = nextIdentity.fetch_add (1);
    uint64_t generation = 0;
    SnapshotMedia media;
    Data::Model::ProjectUniquePtr project;
    std::unique_ptr<Render::Planning::ScenePlan> prepared;
    std::vector<std::string> variants;
    std::string structure;
    Render::RenderSettings settings;
};

struct lwe_scene {
    const std::thread::id owner = std::this_thread::get_id ();
    uint64_t generation;
    uint32_t width, height;
    bool stopped = false;
    bool evaluating = false;
    bool renderAttempted = false;
    SnapshotMedia media;
    Audio::Drivers::Recorders::PlaybackRecorder recorder;
    Audio::Drivers::Detectors::AudioPlayingDetector detector;
    std::unique_ptr<Audio::Drivers::AudioDriver> driver;
    std::unique_ptr<Audio::AudioContext> audio;
    Data::Model::ProjectUniquePtr ownedProject;
    std::unique_ptr<lwe_scene_plan> plan;
    Data::Model::Project* project = nullptr;
    std::unique_ptr<Render::Planning::BorrowedPrograms> borrowed;
    std::unique_ptr<Render::RenderContext> context;
    std::unique_ptr<Render::Wallpapers::CScene> renderer;

    explicit lwe_scene (
	const lwe_scene_options& options, std::unique_ptr<lwe_scene_plan> prepared = {},
	std::map<std::string, GLuint> programs = {}, const lwe_scene_audio_bridge* bridge = nullptr
    ) : generation (options.generation), width (options.width), height (options.height) {
	if (prepared) {
	    plan = std::move (prepared);
	    project = plan->project.get ();
	    borrowed = std::make_unique<Render::Planning::BorrowedPrograms> (*plan->prepared, std::move (programs));
	} else {
	    auto assets = Assets::createSceneAssets (
		copyString (options.project_directory), copyString (options.assets_directory), media
	    );
	    auto json = Data::JSON::JSON::parse (assets->readString ("project.json"));
	    ownedProject = Data::Parsers::ProjectParser::parse (json, std::move (assets));
	    project = ownedProject.get ();
	    require (project->type == Data::Model::Project::Type_Scene, "only scene projects are supported");
	}
	currentContext ();
	glewExperimental = GL_TRUE;
	const auto glewResult = glewInit ();
	require (glewResult == GLEW_OK || glewResult == GLEW_ERROR_NO_GLX_DISPLAY, "GLEW initialization failed");
	require (GLEW_VERSION_3_3, "OpenGL 3.3 is required");
#if !NDEBUG
	require (GLEW_KHR_debug, "Debug builds require GL_KHR_debug");
#endif
	glGetError (); // GLEW may probe extensions unavailable in a core context.
	if (bridge) {
	    driver = std::make_unique<Audio::Drivers::ManagedAudioDriver> (
		*bridge, options.audio_enabled != 0, static_cast<int> (options.volume), detector, recorder
	    );
	} else {
	    driver = std::make_unique<Audio::Drivers::SDLAudioDriver> (
		Audio::Drivers::SDLAudioSettings { .enabled = options.audio_enabled != 0,
						   .volume = static_cast<int> (options.volume),
						   .sessionGain = plan ? 0.0f : 1.0f,
						   .requestedFrames = static_cast<Uint16> (plan ? 512 : 4096) },
		detector, recorder
	    );
	}
	if (plan && options.audio_enabled && !driver->isPlaybackAvailable ()) {
	    throw Failure { LWE_FAILED, "audio output initialization failed for staged scene" };
	}
	try {
	    audio = std::make_unique<Audio::AudioContext> (*driver);
	    auto settings = debugSettings (options.debug);
	    if (settings.debug.passLog) {
		enablePassLog ();
	    }
	    settings.failOnObjectSetupError = true;
	    settings.disableParticles = options.disable_particles != 0;
	    settings.disableMouseTrails = options.disable_mouse_trails != 0;
	    settings.disableParallax = options.disable_parallax != 0;
	    if (options.limit_scene_buffers) {
		settings.bufferLimit = { options.width, options.height };
	    }
	    static constexpr std::array decoders { "auto", "nvdec-copy", "no" };
	    settings.hwdec = decoders.at (options.hardware_decoder);
	    context = std::make_unique<Render::RenderContext> (
		settings, plan ? plan->media : media,
		std::vector<const Assets::AssetLocator*> { project->assetLocator.get () },
		[resolve = options.get_proc_address, userdata = options.gl_userdata] (const char* name) {
		    return resolve (userdata, name);
		}
	    );
	    if (plan) {
		context->setImportedTextures (plan->prepared->takeTextures (), *project->assetLocator);
	    }
	    Render::RenderFrame frame;
	    frame.outputSize = { width, height };
	    frame.time = options.initial_time;
	    frame.daytime = options.initial_daytime;
	    frame.unixTimeMs = options.unix_time_ms;
	    context->setFrame (frame);
	    using Resolution = Render::WallpaperState::TextureUVsScaling;
	    static constexpr std::array scaling { Resolution::StretchUVs, Resolution::DefaultUVs,
						  Resolution::ZoomFitUVs, Resolution::ZoomFillUVs };
	    static constexpr std::array clamp { Data::Assets::TextureFlags_NoFlags, Data::Assets::TextureFlags_ClampUVs,
						Data::Assets::TextureFlags_ClampUVsBorder };
	    renderer = std::make_unique<Render::Wallpapers::CScene> (
		*project->wallpaper, *context, *audio, scaling.at (options.scaling), clamp.at (options.clamp),
		borrowed.get ()
	    );
	    if (auto* managed = dynamic_cast<Audio::Drivers::ManagedAudioDriver*> (driver.get ())) {
		managed->start ();
	    }
	} catch (...) {
	    if (auto* managed = dynamic_cast<Audio::Drivers::ManagedAudioDriver*> (driver.get ())) {
		managed->close ();
	    }
	    throw;
	}
    }
    void check (bool allowStopped = false) const {
	if (owner != std::this_thread::get_id ()) {
	    throw Failure { LWE_WRONG_THREAD, "session belongs to another thread" };
	}
	if (evaluating) {
	    throw Failure { LWE_FAILED, "evaluation callback cannot reenter its scene" };
	}
	if (stopped && !allowStopped) {
	    throw Failure { LWE_STOPPED, "session is stopped" };
	}
    }
    void stop () {
	if (stopped) {
	    return;
	}
	currentContext ();
	if (auto* managed = dynamic_cast<Audio::Drivers::ManagedAudioDriver*> (driver.get ())) {
	    managed->close ();
	}
	renderer.reset ();
	context.reset ();
	borrowed.reset ();
	if (plan) {
	    plan->prepared.reset ();
	}
	project = nullptr;
	ownedProject.reset ();
	plan.reset ();
	audio.reset ();
	driver.reset ();
	stopped = true;
    }
};

struct lwe_scene_audio_monitor {
    Audio::Drivers::Recorders::PulseAudioPlaybackRecorder recorder;
};

extern "C" lwe_status lwe_scene_audio_monitor_create (lwe_scene_audio_monitor** out) {
    return boundary ([&] {
	require (out && !*out, "invalid audio monitor output");
	*out = new lwe_scene_audio_monitor {};
    });
}

extern "C" lwe_status
lwe_scene_audio_monitor_poll_stereo (lwe_scene_audio_monitor* monitor, lwe_scene_audio_bands* out) {
    return boundary ([&] {
	require (monitor && out, "invalid audio monitor or bands output");
	monitor->recorder.update ();
	using Audio::Drivers::Recorders::AudioChannel;
	const auto copy = [] (const auto& spectrum, lwe_scene_audio_spectrum& dest) {
	    std::ranges::copy (spectrum.audio16, dest.audio16);
	    std::ranges::copy (spectrum.audio32, dest.audio32);
	    std::ranges::copy (spectrum.audio64, dest.audio64);
	};
	copy (monitor->recorder.spectrum (AudioChannel::Left), out->left);
	copy (monitor->recorder.spectrum (AudioChannel::Right), out->right);
    });
}

extern "C" void lwe_scene_audio_monitor_destroy (lwe_scene_audio_monitor* monitor) { delete monitor; }

extern "C" lwe_status lwe_scene_create (const lwe_scene_options* options, lwe_scene** out) {
    if (out) {
	*out = nullptr;
    }
    return boundary ([&] {
	require (options && out, "null create argument");
	require (options->struct_size == sizeof (*options), "invalid options size");
	if (options->abi_version != LWE_SCENE_ABI_VERSION) {
	    throw Failure { LWE_UNSUPPORTED_VERSION, "unsupported ABI version" };
	}
	clockValues (options->initial_time, options->unix_time_ms);
	require (
	    std::isfinite (options->initial_daytime) && options->initial_daytime >= 0 && options->initial_daytime <= 1,
	    "invalid initial daytime"
	);
	dimensions (options->width, options->height);
	require (options->get_proc_address, "GL procedure resolver is required");
	require (options->audio_enabled <= 1 && options->volume <= 128, "invalid audio settings");
	validateRenderSettings (*options);
	(void)debugSettings (options->debug);
	require (options->hardware_decoder <= LWE_HWDEC_NO, "invalid hardware decoder");
	require (options->scaling <= LWE_SCALING_FILL && options->clamp <= LWE_CLAMP_BORDER, "invalid presentation");
	require (options->project_directory.size && options->assets_directory.size, "asset paths must not be empty");
	*out = new lwe_scene (*options);
    });
}
extern "C" lwe_status lwe_scene_set_evaluator_v1 (lwe_scene* scene, const lwe_scene_evaluator_v1* options) {
    return boundary ([&] {
	require (scene && options, "null evaluator argument");
	scene->check ();
	require (options->struct_size == sizeof (*options), "invalid evaluator size");
	if (options->abi_version != LWE_SCENE_EVALUATOR_VERSION) {
	    throw Failure { LWE_UNSUPPORTED_VERSION, "unsupported evaluator version" };
	}
	if (options->generation != scene->generation) {
	    throw Failure { LWE_STALE_GENERATION, "stale evaluator generation" };
	}
	require (!scene->renderAttempted, "evaluator must be installed before the first render");
	require (options->asset_layout && options->asset_layout_size && options->evaluate, "invalid evaluator inputs");
	auto layout = Render::Evaluation::decodeAssetLayout ({ options->asset_layout, options->asset_layout_size });
	require (layout.identity ().generation == scene->generation, "layout generation mismatch");
	const auto evaluate = options->evaluate;
	void* const userdata = options->userdata;
	scene->renderer->setEvaluator (
	    std::move (layout),
	    [scene, evaluate, userdata, output = std::vector<uint8_t> {}] (
		const std::vector<uint8_t>& input, size_t capacity
	    ) mutable -> std::span<const uint8_t> {
		output.assign (capacity, uint8_t { 0 });
		size_t written = 0;
		EvaluationGuard guard (scene->evaluating);
		const auto status
		    = evaluate (userdata, input.data (), input.size (), output.data (), output.size (), &written);
		if (status != LWE_OK) {
		    throw Failure { LWE_FAILED, "external scene evaluation failed" };
		}
		require (written == capacity, "external frame packet length mismatch");
		return output;
	    }
	);
    });
}
extern "C" lwe_status lwe_scene_set_uniform_evaluator_v1 (
    lwe_scene* scene, uint64_t generation, lwe_scene_uniform_callback evaluate, void* userdata
) {
    return boundary ([&] {
	require (scene && evaluate, "invalid uniform evaluator arguments");
	scene->check ();
	if (generation != scene->generation) {
	    throw Failure { LWE_STALE_GENERATION, "stale uniform evaluator generation" };
	}
	require (!scene->renderAttempted, "uniform evaluator must be installed before the first render");
	scene->renderer->evaluateUniform = [scene, evaluate, userdata] (
					       int32_t object, std::string_view pass, std::string_view name, float time
					   ) -> std::optional<std::array<float, 4>> {
	    std::array<float, 4> values {};
	    uint8_t present = 0;
	    EvaluationGuard guard (scene->evaluating);
	    if (evaluate (
		    userdata, object, { pass.data (), pass.size () }, { name.data (), name.size () }, time,
		    values.data (), &present
		) != LWE_OK
		|| present > 1 || !std::ranges::all_of (values, [] (float value) { return std::isfinite (value); })) {
		throw Failure { LWE_FAILED, "external uniform evaluation failed" };
	    }
	    return present ? std::optional { values } : std::nullopt;
	};
    });
}

extern "C" lwe_status lwe_scene_set_effect_visibility_evaluator_v1 (
    lwe_scene* scene, uint64_t generation, lwe_scene_effect_visibility_callback evaluate, void* userdata
) {
    return boundary ([&] {
	require (scene && evaluate, "invalid effect visibility evaluator arguments");
	scene->check ();
	if (generation != scene->generation) {
	    throw Failure { LWE_STALE_GENERATION, "stale effect visibility evaluator generation" };
	}
	require (
	    !scene->renderAttempted && !scene->renderer->evaluateEffectVisibility,
	    "effect visibility evaluator must be installed once before the first render"
	);
	scene->renderer->evaluateEffectVisibility
	    = [scene, evaluate,
	       userdata] (int32_t image, uint32_t effect, float time, bool current) -> std::optional<bool> {
	    uint32_t value = 0;
	    uint32_t present = 0;
	    EvaluationGuard guard (scene->evaluating);
	    if (evaluate (userdata, image, effect, time, current, &value, &present) != LWE_OK || present > 1
		|| (present && value > 1)) {
		throw Failure { LWE_FAILED, "external effect visibility evaluation failed" };
	    }
	    return present ? std::optional { value != 0 } : std::nullopt;
	};
    });
}

extern "C" lwe_status lwe_scene_set_timeline_event_selector_v1 (
    lwe_scene* scene, uint64_t generation, lwe_scene_timeline_event_selector selectEvents
) {
    return boundary ([&] {
	require (scene && selectEvents, "invalid timeline event selector arguments");
	scene->check ();
	if (generation != scene->generation) {
	    throw Failure { LWE_STALE_GENERATION, "stale timeline event selector generation" };
	}
	require (
	    !scene->renderAttempted && !scene->renderer->selectTimelineEvents,
	    "timeline event selector must be installed once before the first render"
	);
	scene->renderer->selectTimelineEvents
	    = [scene, selectEvents] (
		  uint32_t mode, uint32_t fps, uint32_t length, float elapsed, std::span<const uint64_t> dueFrames,
		  lwe_scene_timeline_event_cursor& cursor, std::span<lwe_scene_timeline_event_range> ranges
	      ) -> size_t {
	    size_t written = 0;
	    EvaluationGuard guard (scene->evaluating);
	    const auto status = selectEvents (
		mode, fps, length, elapsed, dueFrames.data (), dueFrames.size (), &cursor, ranges.data (),
		ranges.size (), &written
	    );
	    if (status != LWE_OK || written > ranges.size () || !std::isfinite (cursor.cycle) || cursor.cycle < 0
		|| cursor.next > dueFrames.size ()) {
		throw Failure { LWE_FAILED, "external timeline event selection failed" };
	    }
	    for (const auto& range : ranges.first (written)) {
		if (!std::isfinite (range.cycle) || range.cycle < 0 || range.first >= dueFrames.size ()
		    || range.count == 0 || range.count > dueFrames.size () - range.first) {
		    throw Failure { LWE_FAILED, "invalid external timeline event range" };
		}
	    }
	    return written;
	};
    });
}

extern "C" lwe_status
lwe_scene_set_particle_evaluator_v1 (lwe_scene* scene, const lwe_scene_particle_evaluator_v1* options) {
    return boundary ([&] {
	require (scene && options, "null Particle evaluator argument");
	scene->check ();
	require (options->struct_size == sizeof (*options), "invalid Particle evaluator size");
	if (options->abi_version != LWE_SCENE_PARTICLE_EVALUATOR_VERSION) {
	    throw Failure { LWE_UNSUPPORTED_VERSION, "unsupported Particle evaluator version" };
	}
	if (options->generation != scene->generation) {
	    throw Failure { LWE_STALE_GENERATION, "stale Particle evaluator generation" };
	}
	require (!scene->renderAttempted, "Particle evaluator must be installed before the first render");
	require (
	    options->evaluate && options->step && options->curve && options->oscillate && options->events
		&& options->follow && options->initialize,
	    "missing Particle evaluator callback"
	);
	const auto evaluate = options->evaluate;
	const auto step = options->step;
	const auto curve = options->curve;
	const auto oscillate = options->oscillate;
	const auto events = options->events;
	const auto follow = options->follow;
	const auto initialize = options->initialize;
	void* const userdata = options->userdata;
	scene->renderer->setParticleEvaluator (
	    {
		[scene, evaluate, userdata] (const lwe_scene_particle_input& input) {
		    lwe_scene_particle_output output { -1.0, -1.0f, 0 };
		    EvaluationGuard guard (scene->evaluating);
		    if (evaluate (userdata, &input, &output) != LWE_OK) {
			throw Failure { LWE_FAILED, "external Particle evaluation failed" };
		    }
		    if (!std::isfinite (output.carry) || output.carry < 0.0 || output.carry >= 1.0
			|| !std::isfinite (output.response) || output.response < 0.0f || output.response > 1.0f
			|| output.emit_count > input.available) {
			throw Failure { LWE_FAILED, "invalid external Particle evaluation output" };
		    }
		    return output;
		},
		[scene, step, userdata] (const lwe_scene_particle_step& input, std::span<lwe_scene_particle_row> rows) {
		    EvaluationGuard guard (scene->evaluating);
		    if (step (userdata, &input, rows.data (), static_cast<uint32_t> (rows.size ())) != LWE_OK) {
			throw Failure { LWE_FAILED, "external Particle step failed" };
		    }
		},
		[scene, curve,
		 userdata] (const lwe_scene_particle_curve& input, std::span<lwe_scene_particle_curve_row> rows) {
		    EvaluationGuard guard (scene->evaluating);
		    if (curve (userdata, &input, rows.data (), static_cast<uint32_t> (rows.size ())) != LWE_OK) {
			throw Failure { LWE_FAILED, "external Particle curve evaluation failed" };
		    }
		},
		[scene, oscillate, userdata] (
		    const lwe_scene_particle_oscillation& input, std::span<lwe_scene_particle_oscillation_row> rows
		) {
		    EvaluationGuard guard (scene->evaluating);
		    if (oscillate (userdata, &input, rows.data (), static_cast<uint32_t> (rows.size ())) != LWE_OK) {
			throw Failure { LWE_FAILED, "external Particle oscillation failed" };
		    }
		},
		[scene, events, userdata] (
		    bool death, std::span<lwe_scene_particle_event_row> rows, lwe_scene_particle_draw_random draw,
		    void* randomContext
		) {
		    EvaluationGuard guard (scene->evaluating);
		    if (events (
			    userdata, death, rows.data (), static_cast<uint32_t> (rows.size ()), draw, randomContext
			)
			!= LWE_OK) {
			throw Failure { LWE_FAILED, "external Particle event evaluation failed" };
		    }
		},
		[scene, follow, userdata] (
		    std::span<const lwe_scene_particle_follow_source> sources,
		    std::span<lwe_scene_particle_follow_row> rows
		) {
		    EvaluationGuard guard (scene->evaluating);
		    if (follow (
			    userdata, sources.data (), static_cast<uint32_t> (sources.size ()), rows.data (),
			    static_cast<uint32_t> (rows.size ())
			)
			!= LWE_OK) {
			throw Failure { LWE_FAILED, "external Particle follow evaluation failed" };
		    }
		},
		[scene, initialize, userdata] (const lwe_scene_particle_initializer& input) {
		    float value[3] {};
		    EvaluationGuard guard (scene->evaluating);
		    if (initialize (userdata, &input, &value) != LWE_OK) {
			throw Failure { LWE_FAILED, "external Particle initialization failed" };
		    }
		    return std::array { value[0], value[1], value[2] };
		},
	    }
	);
    });
}
extern "C" lwe_status lwe_scene_set_particle_animation_evaluator_v1 (
    lwe_scene* scene, uint64_t generation, lwe_scene_particle_animation_callback evaluate, void* userdata
) {
    return boundary ([&] {
	require (scene && evaluate, "invalid Particle animation evaluator arguments");
	scene->check ();
	if (generation != scene->generation) {
	    throw Failure { LWE_STALE_GENERATION, "stale Particle animation evaluator generation" };
	}
	require (
	    !scene->renderAttempted && !scene->renderer->evaluateParticleAnimation,
	    "Particle animation evaluator must be installed once before the first render"
	);
	scene->renderer->evaluateParticleAnimation
	    = [scene, evaluate,
	       userdata] (const lwe_scene_particle_animation& input, std::span<lwe_scene_particle_animation_row> rows) {
		  EvaluationGuard guard (scene->evaluating);
		  if (evaluate (userdata, &input, rows.data (), static_cast<uint32_t> (rows.size ())) != LWE_OK) {
		      throw Failure { LWE_FAILED, "external Particle animation evaluation failed" };
		  }
		  if (std::ranges::any_of (rows, [&input] (const auto& row) {
			  return !std::isfinite (row.frame) || row.frame < 0.0f
			      || row.frame >= static_cast<float> (input.frames);
		      })) {
		      throw Failure { LWE_FAILED, "invalid external Particle animation frame" };
		  }
	      };
    });
}
extern "C" lwe_status lwe_scene_set_texture_animation_evaluator_v1 (
    lwe_scene* scene, uint64_t generation, lwe_scene_texture_animation_callback evaluate, void* userdata
) {
    return boundary ([&] {
	require (scene && evaluate, "invalid texture animation evaluator arguments");
	scene->check ();
	if (generation != scene->generation) {
	    throw Failure { LWE_STALE_GENERATION, "stale texture animation evaluator generation" };
	}
	require (
	    !scene->renderAttempted && !scene->renderer->evaluateTextureAnimation,
	    "texture animation evaluator must be installed once before the first render"
	);
	scene->renderer->evaluateTextureAnimation
	    = [scene, evaluate, userdata] (double time, std::span<const float> cycle, std::span<const float> frames) {
		  uint32_t selected = UINT32_MAX;
		  EvaluationGuard guard (scene->evaluating);
		  if (evaluate (
			  userdata, time, cycle.data (), static_cast<uint32_t> (cycle.size ()), frames.data (),
			  static_cast<uint32_t> (frames.size ()), &selected
		      )
		      != LWE_OK) {
		      throw Failure { LWE_FAILED, "external texture animation evaluation failed" };
		  }
		  if (selected != UINT32_MAX && selected >= frames.size ()) {
		      throw Failure { LWE_FAILED, "invalid external texture animation frame" };
		  }
		  return selected;
	      };
    });
}
extern "C" lwe_status lwe_scene_update_frame (lwe_scene* scene, const lwe_scene_update* update) {
    return lwe_scene_update_with_pointer (scene, update, nullptr, 0);
}

extern "C" lwe_status lwe_scene_update_with_pointer (
    lwe_scene* scene, const lwe_scene_update* update, const lwe_scene_pointer_sample* samples, uint32_t count
) {
    return boundary ([&] {
	require (scene && update, "null update argument");
	scene->check ();
	require (update->struct_size == sizeof (*update), "invalid update size");
	if (update->generation != scene->generation) {
	    throw Failure { LWE_STALE_GENERATION, "stale session generation" };
	}
	clockValues (update->time, update->unix_time_ms);
	require (
	    std::isfinite (update->time) && std::isfinite (update->delta_time) && update->delta_time >= 0
		&& std::isfinite (update->daytime) && update->daytime >= 0 && update->daytime <= 1
		&& std::isfinite (update->mouse_x) && std::isfinite (update->mouse_y),
	    "invalid frame values"
	);
	require (
	    update->mouse_buttons <= 3 && update->media_available <= 1 && update->playback_state <= 2
		&& std::isfinite (update->duration) && std::isfinite (update->position),
	    "invalid media or input values"
	);
	require (count <= 256 && (count == 0 || samples), "invalid pointer sample count");
	const std::span events (samples, count);
	require (
	    std::ranges::all_of (
		events,
		[] (const auto& sample) {
		    return std::isfinite (sample.x) && std::isfinite (sample.y) && sample.buttons <= 3;
		}
	    ),
	    "invalid pointer sample"
	);
	const auto readSpectrum = [] (const lwe_scene_audio_spectrum& spectrum) {
	    const auto finite = [] (float value) { return std::isfinite (value); };
	    require (
		std::ranges::all_of (spectrum.audio16, finite) && std::ranges::all_of (spectrum.audio32, finite)
		    && std::ranges::all_of (spectrum.audio64, finite),
		"invalid audio spectrum"
	    );
	    return Audio::Drivers::Recorders::Spectrum { std::to_array (spectrum.audio16),
							 std::to_array (spectrum.audio32),
							 std::to_array (spectrum.audio64) };
	};
	const auto left = readSpectrum (update->bands.left);
	const auto right = readSpectrum (update->bands.right);
	Media::MediaSource::MediaInfo media;
	media.available = update->media_available;
	media.playbackState = static_cast<Media::MediaSource::PlaybackState> (update->playback_state);
	media.title = copyString (update->title);
	media.artist = copyString (update->artist);
	media.album = copyString (update->album);
	media.trackId = copyString (update->track_id);
	auto artwork = copyString (update->artwork_url);
	if (!artwork.empty ()) {
	    media.url = std::move (artwork);
	}
	media.duration = update->duration;
	media.position = update->position;
	currentContext (); // Album-art listeners can upload textures synchronously.
	auto frame = scene->context->getFrame ();
	frame.time = update->time;
	frame.deltaTime = update->delta_time;
	frame.daytime = update->daytime;
	frame.unixTimeMs = update->unix_time_ms;
	++frame.number;
	frame.mouse.position = { update->mouse_x, update->mouse_y };
	frame.mouse.leftClick = update->mouse_buttons & 1 ? Input::Clicked : Input::Released;
	frame.mouse.rightClick = update->mouse_buttons & 2 ? Input::Clicked : Input::Released;
	scene->renderer->setCursorSamples (events);
	scene->context->setFrame (frame);
	scene->recorder.setBands (left, right);
	(scene->plan ? scene->plan->media : scene->media).publish (std::move (media));
    });
}
extern "C" lwe_status lwe_scene_render (lwe_scene* scene, const lwe_scene_target* target) {
    return boundary ([&] {
	require (scene && target, "null render argument");
	scene->check ();
	require (target->struct_size == sizeof (*target) && target->flip_y <= 1, "invalid render target");
	currentContext ();
	require (target->framebuffer == 0 || glIsFramebuffer (target->framebuffer), "invalid framebuffer");
	glBindFramebuffer (GL_FRAMEBUFFER, target->framebuffer);
	require (glCheckFramebufferStatus (GL_FRAMEBUFFER) == GL_FRAMEBUFFER_COMPLETE, "incomplete framebuffer");
	scene->renderAttempted = true;
	scene->renderer->setDestinationFramebuffer (target->framebuffer);
#if !NDEBUG
	GLint debugDepth = 0;
	glGetIntegerv (GL_DEBUG_GROUP_STACK_DEPTH, &debugDepth);
#endif
	try {
	    scene->renderer->render ({ 0, 0, scene->width, scene->height }, target->flip_y != 0);
	} catch (...) {
#if !NDEBUG
	    // CWallpaper and individual objects can have active debug groups
	    // when a synchronous evaluator or drawing operation throws.
	    GLint depth = 0;
	    glGetIntegerv (GL_DEBUG_GROUP_STACK_DEPTH, &depth);
	    while (depth-- > debugDepth) {
		glPopDebugGroup ();
	    }
#endif
	    throw;
	}
    });
}
extern "C" lwe_status lwe_scene_resize (lwe_scene* scene, uint32_t width, uint32_t height) {
    return boundary ([&] {
	require (scene, "null session");
	scene->check ();
	dimensions (width, height);
	scene->width = width;
	scene->height = height;
	auto frame = scene->context->getFrame ();
	frame.outputSize = { width, height };
	scene->context->setFrame (frame);
    });
}
extern "C" lwe_status lwe_scene_set_property (lwe_scene* scene, lwe_string name, lwe_string value) {
    const lwe_plan_property property { name, value };
    return lwe_scene_set_properties (scene, &property, 1);
}

extern "C" lwe_status lwe_scene_set_properties (lwe_scene* scene, const lwe_plan_property* properties, size_t count) {
    return boundary ([&] {
	require (scene, "null session");
	scene->check ();
	require ((properties || count == 0) && count <= 4096, "invalid property batch");
	struct Change {
	    std::string name;
	    Data::Model::Property* property;
	    PropertyValue value;
	};
	std::vector<Change> changes;
	changes.reserve (count);
	std::set<std::string> names;
	size_t total = 0;
	for (size_t i = 0; i < count; ++i) {
	    const auto& property = properties[i];
	    require (
		property.name.size <= 1024 * 1024 && property.value.size <= 1024 * 1024, "property string exceeds 1 MiB"
	    );
	    total += property.name.size + property.value.size;
	    require (total <= 1024 * 1024, "property batch exceeds 1 MiB");
	    auto key = copyString (property.name);
	    const auto found = scene->project->properties.find (key);
	    require (found != scene->project->properties.end (), "unknown property");
	    require (names.insert (key).second, "duplicate property");
	    if (scene->plan && scene->plan->prepared->requiresReprepare (*found->second)) {
		throw Failure { LWE_REPREPARATION_REQUIRED, "property requires asynchronous preparation" };
	    }
	    changes.push_back (
		{ std::move (key), found->second.get (), prepareProperty (*found->second, copyString (property.value)) }
	    );
	}
	for (const auto& change : changes) {
	    auto& current = *change.property;
	    const Data::Model::DynamicValue previous (current);
	    applyProperty (current, change.value);
	    if (previous.getType () != current.getType () || previous.getVec4 () != current.getVec4 ()
		|| previous.getString () != current.getString ()) {
		scene->renderer->getScriptEngine ().userPropertyChanged (change.name);
	    }
	}
    });
}
extern "C" lwe_status lwe_scene_trim_render_targets_v1 (lwe_scene* scene) {
    return boundary ([&] {
	require (scene, "null session");
	scene->check ();
	currentContext ();
	scene->context->releaseVideoDecoders ();
	scene->renderer->releaseAllocations ();
	for (const auto* object : scene->renderer->getObjectsByRenderOrder ()) {
	    if (const auto* renderable = dynamic_cast<const Render::Objects::CRenderable*> (object)) {
		renderable->releaseRenderTargets ();
	    }
	}
    });
}

extern "C" lwe_status lwe_scene_set_audio_paused (lwe_scene* scene, uint64_t generation, uint32_t paused) {
    return boundary ([&] {
	require (scene && paused <= 1, "invalid audio pause");
	scene->check ();
	if (generation != scene->generation) {
	    throw Failure { LWE_STALE_GENERATION, "stale session generation" };
	}
	// Leave stream read positions untouched while the whole Scene is paused.
	scene->detector.setIsPlaying (paused != 0);
    });
}

extern "C" lwe_status lwe_scene_set_audio_gain (lwe_scene* scene, uint64_t generation, float gain, uint32_t mute) {
    return boundary ([&] {
	require (scene, "null session");
	scene->check ();
	if (generation != scene->generation) {
	    throw Failure { LWE_STALE_GENERATION, "stale session generation" };
	}
	require (std::isfinite (gain) && gain >= 0 && gain <= 1 && mute <= 1, "invalid session audio gain");
	if (!scene->driver->isPlaybackAvailable ()) {
	    throw Failure { LWE_FAILED, "audio output is unavailable" };
	}
	scene->driver->setSessionGain (gain, mute != 0);
    });
}
extern "C" lwe_status lwe_scene_stop (lwe_scene* scene) {
    return boundary ([&] {
	require (scene, "null session");
	scene->check (true);
	scene->stop ();
    });
}
extern "C" lwe_status lwe_scene_destroy (lwe_scene** scene) {
    return boundary ([&] {
	require (scene, "null handle address");
	if (!*scene) {
	    return;
	}
	(*scene)->check (true);
	(*scene)->stop ();
	delete *scene;
	*scene = nullptr;
    });
}
extern "C" size_t lwe_scene_error (char* buffer, size_t capacity) {
    const auto size = std::strlen (lastError) + 1;
    if (buffer && capacity) {
	const auto count = std::min (size - 1, capacity - 1);
	std::memcpy (buffer, lastError, count);
	buffer[count] = 0;
    }
    return size;
}

static lwe_status createPlan (
    const lwe_scene_plan_options* options, lwe_scene_plan** out_plan, std::optional<std::span<const uint8_t>> packet,
    std::optional<const lwe_scene_package_source*> packageSource = std::nullopt, bool structureOnly = false
) {
    if (out_plan) {
	*out_plan = nullptr;
    }
    return boundary ([&] {
	require (options && out_plan, "null plan options/output");
	require (options->struct_size >= sizeof (*options), "short plan options");
	if (options->abi_version != LWE_SCENE_PLAN_VERSION) {
	    throw Failure { LWE_UNSUPPORTED_VERSION, "unsupported plan ABI version" };
	}
	const auto settings = debugSettings (options->debug);
	const auto* packages = packageSource.value_or (nullptr);
	if (packageSource) {
	    require (packages && packages->struct_size >= sizeof (*packages), "missing or short package source");
	    require (packages->lookup, "missing package lookup callback");
	    constexpr auto knownMounts = (1u << (LWE_SCENE_PACKAGE_COMMON + 1)) - 1;
	    require ((packages->mount_mask & ~knownMounts) == 0, "invalid package mount mask");
	}
	require (
	    options->property_count <= 4096 && (options->properties || !options->property_count),
	    "invalid property snapshot"
	);
	size_t inputBytes = 0;
	const auto account = [&] (lwe_string value) {
	    require (value.data || !value.size, "null snapshot string");
	    require (value.size <= 1024 * 1024, "snapshot string exceeds 1 MiB");
	    require (value.size <= LWE_SCENE_PLAN_MAX_INPUT_BYTES - inputBytes, "total plan input exceeds 8 MiB");
	    inputBytes += value.size;
	};
	// Validate the entire request before any string copy, asset loading or property update.
	account (options->project_directory);
	account (options->assets_directory);
	for (uint32_t i = 0; i < options->property_count; ++i) {
	    account (options->properties[i].name);
	    account (options->properties[i].value);
	}
	std::optional<Render::Evaluation::ImportedSceneAssets> imported;
	if (packet) {
	    require (!packet->empty (), "mesh packet is required");
	    imported.emplace (Render::Evaluation::decodePuppetMeshes (*packet, options->generation));
	}
	auto result = std::make_unique<lwe_scene_plan> ();
	result->settings = settings;
	result->generation = options->generation;
	auto assets = Assets::createSceneAssets (
	    copyString (options->project_directory), copyString (options->assets_directory), result->media, packages
	);
	const auto models = imported && imported->imageModels
	    ? std::optional { std::span<const Data::Parsers::ImportedImageModel> (*imported->imageModels) }
	    : std::nullopt;
	auto materials = imported ? std::move (imported->materials) : Data::Model::ImportedMaterials {};
	auto effects = imported ? std::move (imported->effects) : Data::Model::ImportedEffects {};
	if (imported && imported->project) {
	    result->project = Data::Parsers::ProjectParser::import (
		std::move (*imported->project), std::move (assets), models, std::move (materials), std::move (effects),
		imported->settings ? &*imported->settings : nullptr, std::move (imported->particles)
	    );
	} else {
	    const auto json = Data::JSON::JSON::parse (assets->readString ("project.json"));
	    result->project = Data::Parsers::ProjectParser::parse (
		json, std::move (assets), models, std::move (materials), std::move (effects)
	    );
	}
	for (uint32_t i = 0; i < options->property_count; ++i) {
	    const auto name = copyString (options->properties[i].name);
	    const auto found = result->project->properties.find (name);
	    require (found != result->project->properties.end (), "unknown snapshot property");
	    updateProperty (*found->second, copyString (options->properties[i].value));
	}
	if (structureOnly) {
	    Data::Dumpers::StringPrinter printer;
	    printer.printWallpaper (*result->project->wallpaper);
	    result->structure = printer.str ();
	    *out_plan = result.release ();
	    return;
	}
	require (result->project->type == Data::Model::Project::Type_Scene, "only scene projects are supported");
	result->prepared = std::make_unique<Render::Planning::ScenePlan> (
	    *result->project->wallpaper->as<Data::Model::Scene> (), imported ? &*imported : nullptr,
	    imported ? std::move (imported->textures) : std::map<std::string, Data::Assets::TextureUniquePtr> {},
	    settings
	);
	if (options->debug.flags & LWE_DEBUG_DUMP_STRUCTURE) {
	    Data::Dumpers::StringPrinter printer;
	    printer.printWallpaper (*result->project->wallpaper);
	    result->structure = printer.str ();
	}
	result->project->importedMaterials.clear ();
	result->project->importedEffects.clear ();
	result->project->importedParticles.reset ();
	const auto& variants = result->prepared->variants;
	size_t serializedBytes = 0;
	for (size_t i = 0; i < variants.size (); ++i) {
	    const auto& v = variants[i];
	    auto connections = Render::Planning::declaredConnections (v.vertex, v.fragment);
	    const auto variantId = Render::Planning::variantId (v.vertex, v.fragment, v.roundtrip);
	    result->variants.push_back (
		nlohmann::json (
		    { { "generation", options->generation },
		      { "pass_id", v.passId },
		      { "variant_id", variantId },
		      { "shader", v.name },
		      { "vertex", v.vertex },
		      { "fragment", v.fragment },
		      { "transform_version", 1 },
		      { "roundtrip_required", v.roundtrip },
		      { "output", { { "language", "GLSL" }, { "version", 330 }, { "profile", "core" } } },
		      { "declared_connections", connections },
		      { "default_texture_files", result->prepared->defaultTextureFiles (v.passId) } }
		).dump ()
	    );
	    serializedBytes += result->variants.back ().size ();
	    require (serializedBytes <= 256 * 1024 * 1024, "plan metadata exceeds 256 MiB");
	}
	*out_plan = result.release ();
    });
}
extern "C" lwe_status lwe_scene_plan_create (const lwe_scene_plan_options* options, lwe_scene_plan** out_plan) {
    return createPlan (options, out_plan, std::nullopt);
}
extern "C" lwe_status lwe_scene_plan_create_with_meshes_v1 (
    const lwe_scene_plan_options* options, const uint8_t* packet, size_t packet_size, lwe_scene_plan** out_plan
) {
    return createPlan (options, out_plan, packet ? std::span (packet, packet_size) : std::span<const uint8_t> {});
}
extern "C" lwe_status lwe_scene_plan_create_with_packages_v1 (
    const lwe_scene_plan_options* options, const uint8_t* packet, size_t packet_size,
    const lwe_scene_package_source* packages, lwe_scene_plan** out_plan
) {
    return createPlan (
	options, out_plan, packet ? std::span (packet, packet_size) : std::span<const uint8_t> {}, packages
    );
}
extern "C" lwe_status lwe_scene_plan_count (const lwe_scene_plan* plan, uint32_t* count) {
    return boundary ([&] {
	require (plan && count, "null plan/count");
	*count = plan->variants.size ();
    });
}
extern "C" lwe_status lwe_scene_plan_copy_variant (
    const lwe_scene_plan* plan, uint32_t index, char* buffer, size_t capacity, size_t* required
) {
    return boundary ([&] {
	require (plan && required && (buffer || !capacity), "null plan/copy argument");
	require (index < plan->variants.size (), "variant index out of range");
	const auto& json = plan->variants[index];
	*required = json.size () + 1;
	if (!buffer && !capacity) {
	    return;
	}
	if (capacity < *required) {
	    throw Failure { LWE_BUFFER_TOO_SMALL, "variant buffer too small" };
	}
	std::memcpy (buffer, json.c_str (), *required);
    });
}
extern "C" lwe_status lwe_scene_plan_destroy (lwe_scene_plan** plan) {
    return boundary ([&] {
	require (plan, "null plan pointer");
	delete *plan;
	*plan = nullptr;
    });
}
namespace {
void checkTexturePacket (const lwe_scene_plan* plan, const uint8_t* packet, size_t packetSize) {
    require (plan && plan->prepared && packet && packetSize >= 32, "invalid plan TEX packet");
    // The shared decoder checks the magic, length, generation and TEX table.
    require (
	(packet[4] == 2 || packet[4] == 15 || packet[4] == 19) && packet[5] == 0 && packet[6] == 0 && packet[7] == 1
	    && std::all_of (packet + 24, packet + 32, [] (uint8_t byte) { return byte == 0; }),
	"expected TEX-only LWMP packet"
    );
}
}
extern "C" lwe_status lwe_scene_plan_add_textures_v1 (lwe_scene_plan* plan, const uint8_t* packet, size_t packet_size) {
    return boundary ([&] {
	checkTexturePacket (plan, packet, packet_size);
	auto imported = Render::Evaluation::decodePuppetMeshes ({ packet, packet_size }, plan->generation);
	plan->prepared->addTextures (std::move (imported.textures));
    });
}
extern "C" lwe_status lwe_scene_plan_add_texture_segments_v1 (
    lwe_scene_plan* plan, const uint8_t* packet, size_t packet_size, const lwe_byte_slice* segments,
    size_t segment_count
) {
    return boundary ([&] {
	checkTexturePacket (plan, packet, packet_size);
	require (segments && segment_count > 0 && segment_count <= 16384, "invalid plan TEX segment count");
	size_t remaining = 1u << 30;
	std::vector<std::span<const uint8_t>> payloads;
	payloads.reserve (segment_count);
	for (const auto& segment : std::span (segments, segment_count)) {
	    require (segment.data || segment.size == 0, "null plan TEX segment data");
	    require (segment.size <= remaining, "plan TEX segments exceed byte limit");
	    remaining -= segment.size;
	    payloads.emplace_back (segment.data, segment.size);
	}
	auto imported = Render::Evaluation::decodePuppetMeshes ({ packet, packet_size }, plan->generation, payloads);
	plan->prepared->addTextures (std::move (imported.textures));
    });
}

namespace {
void copyResult (const std::string& value, char* buffer, size_t capacity, size_t* required) {
    require (required && (buffer || !capacity), "invalid copy argument");
    *required = value.size () + 1;
    if (!buffer && !capacity) {
	return;
    }
    if (capacity < *required) {
	throw Failure { LWE_BUFFER_TOO_SMALL, "buffer too small" };
    }
    std::memcpy (buffer, value.c_str (), *required);
}
}
extern "C" lwe_status
lwe_scene_plan_copy_structure (const lwe_scene_plan* plan, char* buffer, size_t capacity, size_t* required) {
    return boundary ([&] {
	require (plan, "null plan");
	copyResult (plan->structure, buffer, capacity, required);
    });
}
extern "C" lwe_status lwe_project_structure_create (const lwe_scene_plan_options* options, lwe_scene_plan** out_plan) {
    return createPlan (options, out_plan, std::nullopt, std::nullopt, true);
}
struct lwe_shader_conversion {
    std::string json;
};
namespace {
std::unique_ptr<lwe_shader_conversion>
convertShaderPair (const std::string& vertex, const std::string& fragment, bool roundtrip) {
    auto converted = Render::Planning::convertShader (vertex, fragment, roundtrip);
    auto result = std::make_unique<lwe_shader_conversion> ();
    result->json = nlohmann::json {
	{ "version", 1 },
	{ "variant_id", Render::Planning::variantId (vertex, fragment, roundtrip) },
	{ "compiler_identity", Render::Planning::shaderCompilerIdentity () },
	{ "vertex", std::move (converted.vertex) },
	{ "fragment", std::move (converted.fragment) },
	{ "source_id", std::move (converted.sourceId) },
	{ "connection_id", std::move (converted.connectionId) },
	{ "connections", std::move (converted.connections) },
	{ "output", { { "language", "GLSL" }, { "version", 330 }, { "profile", "core" } } }
    }.dump ();
    require (result->json.size () <= 32 * 1024 * 1024, "conversion metadata exceeds 32 MiB");
    return result;
}
}
extern "C" lwe_status lwe_scene_plan_convert (const lwe_scene_plan* plan, uint32_t index, lwe_shader_conversion** out) {
    if (out) {
	*out = nullptr;
    }
    return boundary ([&] {
	require (
	    plan && plan->prepared && out && index < plan->prepared->variants.size (), "invalid conversion argument"
	);
	const auto& v = plan->prepared->variants[index];
	*out = convertShaderPair (v.vertex, v.fragment, v.roundtrip).release ();
    });
}
extern "C" lwe_status
lwe_shader_convert_standalone_v1 (lwe_string vertex, lwe_string fragment, lwe_shader_conversion** out) {
    if (out) {
	*out = nullptr;
    }
    return boundary ([&] {
	require (out, "null conversion output");
	const auto copySource = [] (lwe_string input) {
	    auto source = copyString (input);
	    require (!source.empty (), "empty shader source");
	    require (
		source.find ("#include") == std::string::npos && source.find ("#require") == std::string::npos,
		"standalone shaders cannot include or require modules"
	    );
	    return source;
	};
	using namespace Render::Shaders;
	const Assets::AssetLocator assets (std::make_unique<FileSystem::Container> ());
	const ShaderUnit vert (
	    GLSLContext::UnitType_Vertex, "standalone.vert", copySource (vertex), assets, {}, {}, {}, {}, {}
	);
	const ShaderUnit frag (
	    GLSLContext::UnitType_Fragment, "standalone.frag", copySource (fragment), assets, {}, {}, {}, {}, {}
	);
	*out
	    = convertShaderPair (vert.prepareSource (frag, {}, {}), frag.prepareSource (vert, {}, {}), true).release ();
    });
}
extern "C" lwe_status
lwe_shader_conversion_copy (const lwe_shader_conversion* conversion, char* buffer, size_t capacity, size_t* required) {
    return boundary ([&] {
	require (conversion, "null conversion");
	copyResult (conversion->json, buffer, capacity, required);
    });
}
extern "C" lwe_status lwe_shader_conversion_destroy (lwe_shader_conversion** conversion) {
    return boundary ([&] {
	require (conversion, "null conversion pointer");
	delete *conversion;
	*conversion = nullptr;
    });
}
extern "C" lwe_status lwe_shader_compiler_identity (char* buffer, size_t capacity, size_t* required) {
    return boundary ([&] { copyResult (Render::Planning::shaderCompilerIdentity (), buffer, capacity, required); });
}

namespace {
struct Connection {
    uint32_t type;
    int size;
    int location;
};
using ConnectionKey = std::pair<std::string, std::string>;
struct PreparedProgram {
    std::string pass;
    GLuint program;
    std::map<ConnectionKey, Connection> gpu;
    std::vector<std::pair<std::string, int>> outputs;
};
std::string metadataString (lwe_string value) {
    require (value.data && value.size <= 32 * 1024 * 1024, "invalid conversion metadata size");
    require (!std::memchr (value.data, 0, value.size), "embedded NUL in metadata");
    return { value.data, value.size };
}
std::string normalizedName (std::string name) {
    if (name.ends_with ("[0]")) {
	name.resize (name.size () - 3);
    }
    return name;
}
PreparedProgram prepareConnections (const lwe_completed_program& entry, const nlohmann::json& connections, bool fixed) {
    const auto gpu = nlohmann::json::parse (metadataString (entry.program_reflection_json));
    require (
	connections.is_array () && connections.size () <= 16384 && gpu.is_array () && gpu.size () <= 16384,
	"invalid connection metadata"
    );
    std::map<ConnectionKey, Connection> cpu;
    PreparedProgram result { copyString (entry.pass_id), entry.program, {}, {} };
    for (const auto& c : connections) {
	const auto storage = c.at ("storage").get<std::string> ();
	const auto name = c.at ("name").get<std::string> ();
	require (name.size () <= 65536, "connection name too long");
	const auto location = c.at ("location").get<int> ();
	if (storage == "fragment_output") {
	    result.outputs.emplace_back (name, location < 0 ? 0 : location);
	} else if (storage == "uniform" || storage == "attribute") {
	    const auto& dimensions = c.at ("array_dimensions");
	    Connection info { c.at ("gl_type").get<uint32_t> (),
			      dimensions.empty () ? 1 : dimensions.at (0).get<int> (), location };
	    require (
		info.size > 0 && cpu.emplace (ConnectionKey { storage, normalizedName (name) }, info).second,
		"invalid/duplicate CPU connection"
	    );
	}
    }
    std::set<ConnectionKey> present;
    for (const auto& c : gpu) {
	const auto storage = c.at ("storage").get<std::string> ();
	const auto name = c.at ("name").get<std::string> ();
	require (
	    (storage == "uniform" || storage == "attribute") && name.size () <= 65536,
	    "invalid GPU connection name/storage"
	);
	Connection info { c.at ("gl_type").get<uint32_t> (), c.at ("array_size").get<int> (),
			  c.at ("location").get<int> () };
	const ConnectionKey key { storage, normalizedName (name) };
	const auto expected = cpu.find (key);
	require (expected != cpu.end (), "unexpected GPU connection");
	require (
	    info.type == expected->second.type && info.size > 0 && info.size <= expected->second.size
		&& info.location >= 0,
	    "GPU connection type/array/location mismatch"
	);
	if (storage == "attribute" && expected->second.location >= 0) {
	    require (info.location == expected->second.location, "GPU attribute location mismatch");
	}
	require (
	    present.insert (key).second && result.gpu.emplace (ConnectionKey { storage, name }, info).second,
	    "duplicate GPU connection"
	);
    }
    if (fixed) {
	for (const auto& [key, _] : cpu) {
	    require (present.contains (key), "required fixed connection missing");
	}
    }
    return result;
}
void validateProgram (const PreparedProgram& prepared) {
    const auto program = prepared.program;
    require (glIsProgram (program), "invalid program name");
    if (GLEW_KHR_parallel_shader_compile || GLEW_ARB_parallel_shader_compile) {
	GLint complete = GL_FALSE;
	glGetProgramiv (program, GL_COMPLETION_STATUS_KHR, &complete);
	require (complete == GL_TRUE, "program compilation is incomplete");
    }
    GLint linked = GL_FALSE;
    glGetProgramiv (program, GL_LINK_STATUS, &linked);
    require (linked == GL_TRUE, "program is not linked");
    size_t seen = 0;
    for (const auto& storage : { std::string ("uniform"), std::string ("attribute") }) {
	const bool uniform = storage == "uniform";
	GLint count = 0, maxLength = 0;
	glGetProgramiv (program, uniform ? GL_ACTIVE_UNIFORMS : GL_ACTIVE_ATTRIBUTES, &count);
	glGetProgramiv (program, uniform ? GL_ACTIVE_UNIFORM_MAX_LENGTH : GL_ACTIVE_ATTRIBUTE_MAX_LENGTH, &maxLength);
	require (count >= 0 && count <= 16384 && maxLength >= 0 && maxLength <= 65536, "GL reflection exceeds limit");
	std::vector<char> name (std::max (maxLength, 1));
	for (GLint i = 0; i < count; ++i) {
	    GLint size = 0;
	    GLenum type = 0;
	    GLsizei length = 0;
	    if (uniform) {
		glGetActiveUniform (program, i, name.size (), &length, &size, &type, name.data ());
	    } else {
		glGetActiveAttrib (program, i, name.size (), &length, &size, &type, name.data ());
	    }
	    const auto found = prepared.gpu.find ({ storage, std::string (name.data (), length) });
	    require (found != prepared.gpu.end (), "unexpected active GPU connection");
	    const auto location
		= uniform ? glGetUniformLocation (program, name.data ()) : glGetAttribLocation (program, name.data ());
	    require (
		type == found->second.type && size == found->second.size && location == found->second.location,
		"GPU program reflection mismatch"
	    );
	    ++seen;
	}
    }
    require (seen == prepared.gpu.size (), "missing active GPU connection");
    for (const auto& [name, location] : prepared.outputs) {
	require (glGetFragDataLocation (program, name.c_str ()) == location, "fragment output mismatch");
    }
}
}
struct lwe_scene_program_set {
    uint64_t planIdentity;
    uint64_t generation;
    uint64_t shareGroup;
    std::vector<PreparedProgram> programs;
};
extern "C" lwe_status lwe_scene_program_set_prepare (
    const lwe_scene_plan* plan, uint64_t share_group, const lwe_completed_program* programs, uint32_t program_count,
    lwe_scene_program_set** out
) {
    if (out) {
	*out = nullptr;
    }
    return boundary ([&] {
	require (plan && out && share_group && programs, "null program-set argument");
	require (plan->prepared != nullptr, "structure snapshot has no render plan");
	const auto& variants = plan->prepared->variants;
	require (program_count == variants.size (), "incomplete program set");
	size_t metadataBytes = 0;
	for (uint32_t i = 0; i < program_count; ++i) {
	    require (programs[i].struct_size == sizeof (programs[i]), "invalid completed program size");
	    for (const auto size : { programs[i].conversion_json.size, programs[i].program_reflection_json.size }) {
		require (
		    size <= 32 * 1024 * 1024 && size <= 256 * 1024 * 1024 - metadataBytes,
		    "program-set metadata exceeds limit"
		);
		metadataBytes += size;
	    }
	}
	auto result = std::make_unique<lwe_scene_program_set> ();
	result->planIdentity = plan->identity;
	result->generation = plan->generation;
	result->shareGroup = share_group;
	std::map<std::string, const Render::Planning::PlannedVariant*> planned;
	for (const auto& variant : variants) {
	    planned.emplace (variant.passId, &variant);
	}
	std::set<std::string> seen;
	for (uint32_t i = 0; i < program_count; ++i) {
	    const auto& entry = programs[i];
	    require (entry.struct_size == sizeof (entry) && entry.program, "invalid completed program record");
	    if (entry.generation != plan->generation) {
		throw Failure { LWE_STALE_GENERATION, "stale completed program" };
	    }
	    require (entry.share_group == share_group, "wrong share group");
	    const auto pass = copyString (entry.pass_id);
	    require (seen.insert (pass).second, "duplicate pass ID");
	    const auto found = planned.find (pass);
	    require (found != planned.end (), "unexpected pass ID");
	    const auto* v = found->second;
	    const auto id = Render::Planning::variantId (v->vertex, v->fragment, v->roundtrip);
	    require (copyString (entry.variant_id) == id, "variant mismatch");
	    const auto metadata = nlohmann::json::parse (metadataString (entry.conversion_json));
	    require (
		metadata.at ("version") == 1 && metadata.at ("variant_id") == id
		    && metadata.at ("compiler_identity") == Render::Planning::shaderCompilerIdentity (),
		"conversion identity mismatch"
	    );
	    require (
		metadata.at ("output")
		    == nlohmann::json { { "language", "GLSL" }, { "version", 330 }, { "profile", "core" } },
		"output conditions mismatch"
	    );
	    if (!v->roundtrip) {
		require (
		    metadata.at ("vertex") == v->vertex && metadata.at ("fragment") == v->fragment,
		    "fixed source mismatch"
		);
	    }
	    require (
		metadata.at ("source_id")
		    == Render::Planning::variantId (metadata.at ("vertex"), metadata.at ("fragment"), false),
		"converted source digest mismatch"
	    );
	    require (
		metadata.at ("connection_id")
		    == Render::Planning::variantId ("lwe-connections-v1", metadata.at ("connections").dump (), false),
		"connection digest mismatch"
	    );
	    result->programs.push_back (prepareConnections (entry, metadata.at ("connections"), !v->roundtrip));
	}
	*out = result.release ();
    });
}
extern "C" lwe_status lwe_scene_program_set_destroy (lwe_scene_program_set** programs) {
    return boundary ([&] {
	require (programs, "null program-set pointer");
	delete *programs;
	*programs = nullptr;
    });
}
static lwe_status attachScene (
    lwe_scene_plan** plan, const lwe_scene_attach_options* options, lwe_scene** out,
    const lwe_scene_audio_bridge* bridge, bool managed
) {
    if (out) {
	*out = nullptr;
    }
    return boundary ([&] {
	if (managed) {
	    require (bridge && bridge->struct_size == sizeof (*bridge), "invalid audio bridge size");
	    if (bridge->abi_version != LWE_SCENE_AUDIO_BRIDGE_VERSION) {
		throw Failure { LWE_UNSUPPORTED_VERSION, "unsupported audio bridge version" };
	    }
	    require (
		bridge->context && bridge->retain && bridge->release && bridge->open_paused && bridge->start
		    && bridge->close_and_quiesce,
		"invalid audio bridge callbacks"
	    );
	}
	require (plan && *plan && options && out, "null attach argument");
	require ((*plan)->prepared != nullptr, "structure snapshot has no render plan");
	require (options->struct_size >= sizeof (*options), "short attach options");
	if (options->abi_version != LWE_SCENE_ATTACH_VERSION) {
	    throw Failure { LWE_UNSUPPORTED_VERSION, "unsupported attach version" };
	}
	const auto& o = options->scene;
	require (o.struct_size == sizeof (o) && o.abi_version == LWE_SCENE_ABI_VERSION, "invalid scene options");
	if (o.generation != (*plan)->generation) {
	    throw Failure { LWE_STALE_GENERATION, "stale plan generation" };
	}
	dimensions (o.width, o.height);
	clockValues (o.initial_time, o.unix_time_ms);
	require (
	    std::isfinite (o.initial_daytime) && o.initial_daytime >= 0 && o.initial_daytime <= 1, "invalid daytime"
	);
	require (o.get_proc_address && o.audio_enabled <= 1 && o.volume <= 128, "invalid scene configuration");
	validateRenderSettings (o);
	const auto debug = debugSettings (o.debug);
	const auto& planned = (*plan)->settings.debug;
	require (
	    debug.debug.baseOnly == planned.baseOnly && debug.debug.skipEffects == planned.skipEffects,
	    "render debug settings differ from prepared plan"
	);
	require (o.hardware_decoder <= LWE_HWDEC_NO, "invalid hardware decoder");
	require (o.scaling <= LWE_SCALING_FILL && o.clamp <= LWE_CLAMP_BORDER, "invalid presentation");
	const auto* prepared = options->program_set;
	require (
	    prepared && prepared->planIdentity == (*plan)->identity && prepared->shareGroup == options->share_group,
	    "program set belongs to another plan/share group"
	);
	if (prepared->generation != o.generation) {
	    throw Failure { LWE_STALE_GENERATION, "stale program set" };
	}
	currentContext ();
	glewExperimental = GL_TRUE;
	const auto glew = glewInit ();
	require (
	    (glew == GLEW_OK || glew == GLEW_ERROR_NO_GLX_DISPLAY) && GLEW_VERSION_3_3, "GLEW/OpenGL 3.3 required"
	);
	glGetError ();
	std::map<std::string, GLuint> programs;
	for (const auto& entry : prepared->programs) {
	    validateProgram (entry);
	    programs.emplace (entry.pass, entry.program);
	}
	std::unique_ptr<lwe_scene_plan> consumed (*plan);
	*plan = nullptr;
	consumed->variants.clear ();
	consumed->prepared->variants.clear ();
	*out = new lwe_scene (o, std::move (consumed), std::move (programs), bridge);
    });
}

extern "C" lwe_status
lwe_scene_attach (lwe_scene_plan** plan, const lwe_scene_attach_options* options, lwe_scene** out) {
    return attachScene (plan, options, out, nullptr, false);
}
extern "C" lwe_status lwe_scene_attach_managed_audio_v1 (
    lwe_scene_plan** plan, const lwe_scene_attach_options* options, const lwe_scene_audio_bridge* audio, lwe_scene** out
) {
    return attachScene (plan, options, out, audio, true);
}
