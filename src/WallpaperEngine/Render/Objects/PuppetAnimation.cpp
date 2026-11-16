#include "PuppetAnimation.h"

#include <algorithm>
#include <cmath>
#include <glm/gtc/matrix_transform.hpp>
#include <glm/gtc/quaternion.hpp>

using namespace WallpaperEngine::Data::Model;
using namespace WallpaperEngine::Render::Objects;

namespace {
constexpr float scaleEpsilon = 1.0e-6f;
const glm::quat identityRotation (1.0f, 0.0f, 0.0f, 0.0f);

struct Pose {
    glm::vec3 position;
    glm::quat rotation;
    glm::vec3 scale;
};

Pose bindPose (const glm::mat4& local) {
    glm::mat3 rotation (local);
    glm::vec3 scale;
    for (int axis = 0; axis < 3; ++axis) {
	scale[axis] = glm::length (rotation[axis]);
	if (scale[axis] > scaleEpsilon) {
	    rotation[axis] /= scale[axis];
	}
    }
    if (glm::determinant (rotation) < 0.0f) {
	scale.x = -scale.x;
	rotation[0] = -rotation[0];
    }
    return { glm::vec3 (local[3]), glm::normalize (glm::quat_cast (rotation)), scale };
}

glm::quat rotationFor (const glm::vec3& angles) {
    return glm::normalize (
	glm::angleAxis (angles.z, glm::vec3 (0.0f, 0.0f, 1.0f))
	* glm::angleAxis (angles.y, glm::vec3 (0.0f, 1.0f, 0.0f))
	* glm::angleAxis (angles.x, glm::vec3 (1.0f, 0.0f, 0.0f))
    );
}

Pose sample (const std::vector<PuppetKeyframe>& track, float position) {
    const auto frame = static_cast<size_t> (position);
    const auto next = std::min (frame + 1, track.size () - 1);
    const auto blend = position - static_cast<float> (frame);
    return {
	glm::mix (track[frame].position, track[next].position, blend),
	glm::normalize (glm::slerp (rotationFor (track[frame].rotation), rotationFor (track[next].rotation), blend)),
	glm::mix (track[frame].scale, track[next].scale, blend),
    };
}

float framePosition (const PuppetClip& clip, float time, float rate) {
    const auto span = static_cast<float> (clip.tracks.front ().size () - 1);
    const auto position = time * clip.fps * rate;
    if (span == 0.0f || !std::isfinite (position)) {
	return 0.0f;
    }
    if (clip.loop) {
	const auto wrapped = std::fmod (position, span);
	return wrapped < 0.0f ? wrapped + span : wrapped;
    }
    return std::clamp (position, 0.0f, span);
}

void applyBlend (Pose& pose, const Pose& sampled, float blend) {
    pose.position = glm::mix (pose.position, sampled.position, blend);
    pose.rotation = glm::normalize (glm::slerp (pose.rotation, sampled.rotation, blend));
    pose.scale = glm::mix (pose.scale, sampled.scale, blend);
}

void applyAdditive (Pose& pose, const Pose& sampled, const Pose& reference, float blend) {
    pose.position += (sampled.position - reference.position) * blend;
    const auto delta = glm::normalize (glm::inverse (reference.rotation) * sampled.rotation);
    pose.rotation = glm::normalize (pose.rotation * glm::slerp (identityRotation, delta, blend));
    for (int axis = 0; axis < 3; ++axis) {
	if (std::abs (reference.scale[axis]) > scaleEpsilon) {
	    const auto ratio = sampled.scale[axis] / reference.scale[axis];
	    if (std::isfinite (ratio)) {
		pose.scale[axis] *= glm::mix (1.0f, ratio, blend);
	    }
	}
    }
}

std::vector<Pose> composePose (const PuppetModel& model, std::span<const PuppetLayer> layers, float time) {
    std::vector<Pose> pose;
    pose.reserve (model.bones.size ());
    for (const auto& bone : model.bones) {
	pose.push_back (bindPose (bone.bindLocal));
    }

    bool applied = false;
    bool matched = false;
    for (const auto& layer : layers) {
	const auto clip = std::ranges::find (model.clips, layer.animationId, &PuppetClip::id);
	if (clip == model.clips.end ()) {
	    continue;
	}
	matched = true;
	if (!layer.visible || !std::isfinite (layer.blend)) {
	    continue;
	}
	const auto position = layer.clipTime ? framePosition (*clip, *layer.clipTime, 1.0f)
					    : framePosition (*clip, time, layer.rate);
	const auto blend = std::clamp (layer.blend, 0.0f, 1.0f);
	for (size_t index = 0; index < pose.size (); ++index) {
	    const auto& track = clip->tracks[index];
	    const auto sampled = sample (track, position);
	    if (layer.additive) {
		applyAdditive (pose[index], sampled, sample (track, 0.0f), blend);
	    } else {
		applyBlend (pose[index], sampled, blend);
	    }
	}
	applied = true;
    }

    if (!applied && matched) {
	return {};
    }
    // Wallpapers without a matching layer play the first clip.
    if (!applied) {
	const auto& clip = model.clips.front ();
	const auto position = framePosition (clip, time, 1.0f);
	for (size_t index = 0; index < pose.size (); ++index) {
	    pose[index] = sample (clip.tracks[index], position);
	}
    }
    return pose;
}

std::vector<glm::mat4> skinMatrices (const PuppetModel& model, const std::vector<Pose>& pose) {
    std::vector<glm::mat4> world;
    std::vector<glm::mat4> skin;
    world.reserve (model.bones.size ());
    skin.reserve (model.bones.size ());
    for (size_t index = 0; index < model.bones.size (); ++index) {
	const auto& bone = model.bones[index];
	const auto& localPose = pose[index];
	auto local = glm::translate (glm::mat4 (1.0f), localPose.position) * glm::mat4_cast (localPose.rotation);
	local = glm::scale (local, localPose.scale);
	world.push_back (bone.parent < 0 ? local : world[bone.parent] * local);
	skin.push_back (world.back () * bone.inverseBindWorld);
    }
    return skin;
}

glm::vec3 skinVertex (const PuppetVertex& vertex, const std::vector<glm::mat4>& skin) {
    glm::vec3 result (0.0f);
    float totalWeight = 0.0f;
    for (int index = 0; index < 4; ++index) {
	const auto bone = vertex.bones[index];
	const auto weight = vertex.weights[index];
	if (weight > 0.0f && bone < skin.size ()) {
	    result += weight * glm::vec3 (skin[bone] * glm::vec4 (vertex.position, 1.0f));
	    totalWeight += weight;
	}
    }
    return totalWeight > 0.0f ? result / totalWeight : vertex.position;
}
}

void WallpaperEngine::Render::Objects::skinPuppet (
    const PuppetModel& model, std::span<const PuppetLayer> layers, float time, std::vector<glm::vec3>& positions
) {
    std::vector<glm::mat4> skin;
    if (!model.clips.empty ()) {
	const auto pose = composePose (model, layers, time);
	if (!pose.empty ()) {
	    skin = skinMatrices (model, pose);
	}
    }

    positions.clear ();
    positions.reserve (model.vertices.size ());
    for (const auto& vertex : model.vertices) {
	const auto position = skinVertex (vertex, skin);
	// Model coordinates are y-down. The render pass uses a flat, y-up mesh.
	positions.emplace_back (position.x, -position.y, 0.0f);
    }
}
