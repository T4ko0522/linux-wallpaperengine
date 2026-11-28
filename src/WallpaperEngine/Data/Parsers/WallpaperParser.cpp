#include "WallpaperParser.h"

#include "ModelParser.h"
#include "ObjectParser.h"
#include "WallpaperEngine/Data/Model/Project.h"
#include "WallpaperEngine/Data/Model/Wallpaper.h"
#include "WallpaperEngine/FileSystem/Container.h"
#include "WallpaperEngine/Logging/Log.h"
#include "WallpaperEngine/Render/Evaluation/FrameExchange.h"

using namespace WallpaperEngine::Data::Parsers;

SceneUniquePtr WallpaperParser::importScene (
    const std::string& filename, Project& project, std::optional<std::span<const ImportedImageModel>> models,
    ImportedSceneSettings& settings
) {
    if (settings.objects) {
	settings.scene.objects = parseObjects (JSON::array (), project, models, std::span (*settings.objects));
    } else {
	const auto source = JSON::parse (project.assetLocator->readString (filename));
	settings.scene.objects
	    = parseObjects (source.require ("objects", "Scenes must have an objects section"), project, models);
    }
    return std::make_unique<Scene> (WallpaperData { filename, project }, std::move (settings.scene));
}

WallpaperUniquePtr
WallpaperParser::parse (const JSON& file, Project& project, std::optional<std::span<const ImportedImageModel>> models) {
    switch (project.type) {
	case Project::Type_Scene:
	    return parseScene (file, project, models);
	case Project::Type_Video:
	    return parseVideo (file, project);
	case Project::Type_Web:
	    return parseWeb (file, project);
	default:
	    sLog.exception ("Unexpected project type value found... This is likely a bug");
    }
}

SceneUniquePtr WallpaperParser::parseScene (
    const JSON& file, Project& project, std::optional<std::span<const ImportedImageModel>> models
) {
    const auto scene = JSON::parse (project.assetLocator->readString (file));
    const auto camera = scene.require ("camera", "Scenes must have a camera section");
    const auto general = scene.require ("general", "Scenes must have a general section");
    const auto projectionOpt = general.optional ("orthogonalprojection");
    const bool projectionIsAuto = !projectionOpt.has_value () || projectionOpt->optional ("auto", false);
    const auto objects = scene.require ("objects", "Scenes must have an objects section");
    const auto& properties = project.properties;

    // TODO: FIND IF THESE DEFAULTS ARE SENSIBLE OR NOT AND PERFORM PROPER VALIDATION WHEN CAMERA PREVIEW AND CAMERA
    // PARALLAX ARE PRESENT

    return std::make_unique <Scene> (
        WallpaperData {
            .filename = file,
            .project = project
        }, SceneData {
            .colors = {
                .ambient  = general.user ("ambientcolor", properties, glm::vec3 (0.0f)),
                .skylight = general.user ("skylightcolor", properties, glm::vec3 (0.0f)),
                .clear = general.user ("clearcolor", properties, glm::vec3 (1.0f)),
            },
            .camera = {
                .fade = general.user ("camerafade", properties, false),
                .preview = general.optional ("camerapreview", false),
                .bloom = {
                    .enabled = general.user ("bloom", properties, false),
                    .strength = general.user ("bloomstrength", properties, 0.0f),
                    .threshold = general.user ("bloomthreshold", properties, 0.0f),
                },
                .parallax = {
                    .enabled = general.user ("cameraparallax", properties, false),
                    .amount = general.user ("cameraparallaxamount", properties, 1.0f),
                    .delay = general.user ("cameraparallaxdelay", properties, 0.0f),
                    .mouseInfluence = general.user ("cameraparallaxmouseinfluence", properties, 1.0f),
                },
                .shake = {
                    .enabled = general.user ("camerashake", properties, false),
                    .amplitude = general.user ("camerashakeamplitude", properties, 0.0f),
                    .roughness = general.user ("camerashakeroughness", properties, 0.0f),
                    .speed = general.user ("camerashakespeed", properties, 0.0f),
                },
                .configuration = {
                    .center = camera.require <glm::vec3> ("center", "Camera must have a center position"),
                    .eye = camera.require <glm::vec3> ("eye", "Camera must have an eye position"),
                    .up = camera.require <glm::vec3> ("up", "Camera must have an up position"),
                },
                .projection = {
                    .width  = projectionIsAuto ? 0 : projectionOpt->require <int> ("width",  "Projection must have a width"),
                    .height = projectionIsAuto ? 0 : projectionOpt->require <int> ("height", "Projection must have a height"),
                    .isAuto = projectionIsAuto,
                    .nearz = camera.user ("nearz", properties, 0.0f),
                    .farz = camera.user ("farz", properties, 1000.0f),
                    .fov = camera.user ("fov", properties, 50.0f),
                    .zoom = general.user ("zoom", properties, 1.0f)
                }
            },
            .objects = parseObjects (objects, project, models),
        }
    );
}

VideoUniquePtr WallpaperParser::parseVideo (const JSON& file, Project& project) {
    return std::make_unique<Video> (WallpaperData { .filename = file, .project = project });
}

WebUniquePtr WallpaperParser::parseWeb (const JSON& file, Project& project) {
    return std::make_unique<Web> (WallpaperData {
	.filename = file,
	.project = project,
    });
}

ObjectList WallpaperParser::parseObjects (
    const JSON& objects, const Project& project, std::optional<std::span<const ImportedImageModel>> models,
    std::optional<std::span<ImportedSceneObject>> imported
) {
    ObjectList result = {};
    size_t slot = 0;
    size_t row = 0;
    const auto append = [&] (const JSON& cur, ObjectData* common, std::vector<ImportedImageEffect>* effects) {
	const ImportedImageModel* model = nullptr;
	if (models) {
	    const auto image = cur.find ("image");
	    const bool isImage = image != cur.end () && image->is_string ();
	    if (row < models->size () && (*models)[row].slot == slot) {
		model = &(*models)[row++];
	    }
	    if (isImage != (model != nullptr)) {
		throw std::runtime_error ("imported Image model roster differs from authored scene");
	    }
	}
	result.emplace_back (ObjectParser::parse (cur, project, model, common, effects));
	++slot;
    };
    if (imported) {
	result.reserve (imported->size ());
	for (auto& object : *imported) {
	    if (object.image) {
		if (!models || row >= models->size () || (*models)[row].slot != slot) {
		    throw std::runtime_error ("missing imported Image model");
		}
		result.emplace_back (
		    ObjectParser::importImage (
			*object.image, std::move (object.common), (*models)[row++], project, *object.imageEffects
		    )
		);
		++slot;
		continue;
	    }
	    if (object.text) {
		if (models && row < models->size () && (*models)[row].slot == slot) {
		    throw std::runtime_error ("imported Image model references a Text");
		}
		result.emplace_back (std::make_unique<Text> (std::move (object.common), std::move (*object.text)));
		++slot;
		continue;
	    }
	    if (object.sound) {
		if (models && row < models->size () && (*models)[row].slot == slot) {
		    throw std::runtime_error ("imported Image model references a Sound");
		}
		result.emplace_back (std::make_unique<Sound> (std::move (object.common), std::move (*object.sound)));
		++slot;
		continue;
	    }
	    if (object.typedOnly) {
		if (models && row < models->size () && (*models)[row].slot == slot) {
		    throw std::runtime_error ("imported Image model references a non-Image");
		}
		if (object.particle) {
		    result.emplace_back (
			ObjectParser::importParticle (
			    JSON::object (), project, std::move (object.common), *object.particle
			)
		    );
		} else {
		    result.emplace_back (std::make_unique<Object> (std::move (object.common)));
		}
		++slot;
		continue;
	    }
	    const auto data = JSON::parse (object.authoredFields, [] (int depth, JSON::parse_event_t, JSON&) {
		if (depth > 64) {
		    throw std::runtime_error ("imported Scene object nesting exceeds limit");
		}
		return true;
	    });
	    if (!data.is_object ()) {
		throw std::runtime_error ("invalid imported Scene object fields");
	    }
	    if (object.typedVisuals) {
		const auto image = data.find ("image");
		const auto sound = data.find ("sound");
		if (object.typedSound && sound != data.end () && sound->is_array ()) {
		    throw std::runtime_error ("missing typed Sound row");
		}
		const auto particle = data.find ("particle");
		const bool isParticle = particle != data.end ()
		    && (particle->is_object () || (particle->is_string () && *particle != "" && *particle != "None"));
		if ((image != data.end () && image->is_string ())
		    || (data.contains ("text") && (sound == data.end () || !sound->is_array ()) && !isParticle)) {
		    throw std::runtime_error ("missing typed Image or Text row");
		}
		if (object.typedParticles && isParticle != object.particle.has_value ()) {
		    throw std::runtime_error ("imported Particle setting roster differs from authored scene");
		}
	    }
	    if (object.particle) {
		if (models && row < models->size () && (*models)[row].slot == slot) {
		    throw std::runtime_error ("imported Image model references a Particle");
		}
		result.emplace_back (
		    ObjectParser::importParticle (data, project, std::move (object.common), *object.particle)
		);
		++slot;
		continue;
	    }
	    append (data, &object.common, object.imageEffects ? &*object.imageEffects : nullptr);
	}
    } else {
	for (const auto& object : objects) {
	    append (object, nullptr, nullptr);
	}
    }
    if (models && row != models->size ()) {
	throw std::runtime_error ("extra imported Image model rows");
    }

    return result;
}
