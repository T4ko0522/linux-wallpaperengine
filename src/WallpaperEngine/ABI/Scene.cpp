#include "wallpaperengine/scene.h"

#include "WallpaperEngine/Assets/SceneAssets.h"
#include "WallpaperEngine/Audio/Drivers/SDLAudioDriver.h"
#include "WallpaperEngine/Data/Model/Property.h"
#include "WallpaperEngine/Data/Parsers/ProjectParser.h"
#include "WallpaperEngine/Render/Wallpapers/CScene.h"

#include <algorithm>
#include <cmath>
#include <cstring>
#include <limits>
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
void dimensions (uint32_t width, uint32_t height) {
    require (width > 0 && height > 0 && width <= INT32_MAX && height <= INT32_MAX, "invalid dimensions");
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

void updateProperty (Data::Model::Property& property, const std::string& text) {
    using namespace Data::Model;
    constexpr auto source = DynamicValue::UpdateSource::User;

    if (auto* combo = dynamic_cast<PropertyCombo*> (&property)) {
	require (combo->tryUpdate (text, source), "unknown combo option");
    } else if (property.is<PropertySlider> ()) {
	const auto value = propertyNumber<float> (text, "invalid slider value");
	require (fitsPropertyInt (value), "slider value is out of range");
	property.update (value, source);
    } else if (property.is<PropertyBoolean> ()) {
	require (text == "true" || text == "false" || text == "1" || text == "0", "invalid boolean value");
	property.update (text == "true" || text == "1", source);
    } else if (property.is<PropertyColor> ()) {
	property.update (propertyColor (text), source);
    } else {
	property.update (text, source);
    }
}

class SnapshotMedia final : public Media::MediaSource {
public:
    void update () override { }
    void publish (MediaInfo info) { publishMediaInfo (std::move (info)); }
};
}

struct lwe_scene {
    const std::thread::id owner = std::this_thread::get_id ();
    uint64_t generation;
    uint32_t width, height;
    bool stopped = false;
    SnapshotMedia media;
    Audio::Drivers::Recorders::PlaybackRecorder recorder;
    Audio::Drivers::Detectors::AudioPlayingDetector detector;
    std::unique_ptr<Audio::Drivers::SDLAudioDriver> driver;
    std::unique_ptr<Audio::AudioContext> audio;
    Data::Model::ProjectUniquePtr project;
    std::unique_ptr<Render::RenderContext> context;
    std::unique_ptr<Render::Wallpapers::CScene> renderer;

    explicit lwe_scene (const lwe_scene_options& options) :
	generation (options.generation), width (options.width), height (options.height) {
	auto assets = Assets::createSceneAssets (
	    copyString (options.project_directory), copyString (options.assets_directory), media
	);
	auto json = Data::JSON::JSON::parse (assets->readString ("project.json"));
	project = Data::Parsers::ProjectParser::parse (json, std::move (assets));
	require (project->type == Data::Model::Project::Type_Scene, "only scene projects are supported");
	currentContext ();
	glewExperimental = GL_TRUE;
	const auto glewResult = glewInit ();
	require (glewResult == GLEW_OK || glewResult == GLEW_ERROR_NO_GLX_DISPLAY, "GLEW initialization failed");
	require (GLEW_VERSION_3_3, "OpenGL 3.3 is required");
#if !NDEBUG
	require (GLEW_KHR_debug, "Debug builds require GL_KHR_debug");
#endif
	glGetError (); // GLEW may probe extensions unavailable in a core context.
	driver = std::make_unique<Audio::Drivers::SDLAudioDriver> (
	    Audio::Drivers::SDLAudioSettings { .enabled = options.audio_enabled != 0,
					       .volume = static_cast<int> (options.volume) },
	    detector, recorder
	);
	audio = std::make_unique<Audio::AudioContext> (*driver);
	Render::RenderSettings settings;
	settings.failOnObjectSetupError = true;
	settings.audio.enabled = options.audio_enabled != 0;
	settings.audio.volume = static_cast<int> (options.volume);
	context = std::make_unique<Render::RenderContext> (
	    settings, media, std::vector<const Assets::AssetLocator*> { project->assetLocator.get () },
	    [resolve = options.get_proc_address, userdata = options.gl_userdata] (const char* name) {
		return resolve (userdata, name);
	    }
	);
	Render::RenderFrame frame;
	frame.outputSize = { width, height };
	frame.time = options.initial_time;
	frame.daytime = options.initial_daytime;
	frame.unixTimeMs = options.unix_time_ms;
	context->setFrame (frame);
	renderer = std::make_unique<Render::Wallpapers::CScene> (
	    *project->wallpaper, *context, *audio, Render::WallpaperState::TextureUVsScaling::StretchUVs, 0
	);
    }
    void check (bool allowStopped = false) const {
	if (owner != std::this_thread::get_id ()) {
	    throw Failure { LWE_WRONG_THREAD, "session belongs to another thread" };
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
	renderer.reset ();
	context.reset ();
	project.reset ();
	audio.reset ();
	driver.reset ();
	stopped = true;
    }
};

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
	require (options->project_directory.size && options->assets_directory.size, "asset paths must not be empty");
	*out = new lwe_scene (*options);
    });
}
extern "C" lwe_status lwe_scene_update_frame (lwe_scene* scene, const lwe_scene_update* update) {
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
	for (auto value : update->audio16) {
	    require (std::isfinite (value), "invalid audio spectrum");
	}
	for (auto value : update->audio32) {
	    require (std::isfinite (value), "invalid audio spectrum");
	}
	for (auto value : update->audio64) {
	    require (std::isfinite (value), "invalid audio spectrum");
	}
	Media::MediaSource::MediaInfo media;
	media.available = update->media_available;
	media.playbackState = static_cast<Media::MediaSource::PlaybackState> (update->playback_state);
	media.title = copyString (update->title);
	media.artist = copyString (update->artist);
	media.album = copyString (update->album);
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
	scene->context->setFrame (frame);
	std::copy_n (update->audio16, 16, scene->recorder.audio16);
	std::copy_n (update->audio32, 32, scene->recorder.audio32);
	std::copy_n (update->audio64, 64, scene->recorder.audio64);
	scene->media.publish (std::move (media));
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
	scene->renderer->setDestinationFramebuffer (target->framebuffer);
	scene->renderer->render ({ 0, 0, scene->width, scene->height }, target->flip_y != 0);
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
    return boundary ([&] {
	require (scene, "null session");
	scene->check ();
	auto key = copyString (name);
	auto text = copyString (value);
	const auto property = scene->project->properties.find (key);
	require (property != scene->project->properties.end (), "unknown property");
	updateProperty (*property->second, text);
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
