#include "UserSettingParser.h"
#include "DynamicValueParser.h"

#include <algorithm>
#include <limits>

#include "WallpaperEngine/Data/Model/Property.h"
#include "WallpaperEngine/Data/Model/UserSetting.h"

using namespace WallpaperEngine::Data::Parsers;
using namespace WallpaperEngine::Data::Builders;

namespace {
std::optional<uint32_t> frameNumber (const json& value) {
    if (!value.is_number_unsigned () || value.get<uint64_t> () > std::numeric_limits<uint32_t>::max ()) {
	return std::nullopt;
    }
    return value.get<uint32_t> ();
}

std::optional<TimelineEvents> parseTimelineEvents (const json& data) {
    const auto animation = data.find ("animation");
    if (animation == data.end () || !animation->is_object ()) {
	return std::nullopt;
    }
    const auto options = animation->find ("options");
    if (options == animation->end () || !options->is_object ()) {
	return std::nullopt;
    }
    const auto mode = options->find ("mode");
    const auto paused = options->find ("startpaused");
    const auto name = options->find ("name");
    if (mode == options->end () || (*mode != "single" && *mode != "loop" && *mode != "mirror")) {
	return std::nullopt;
    }
    const auto events = options->find ("events");
    const auto fps = options->find ("fps");
    const auto length = options->find ("length");
    if (fps == options->end () || length == options->end ()
	|| (events != options->end () && !events->is_null () && !events->is_array ())) {
	return std::nullopt;
    }
    const auto rate = frameNumber (*fps);
    const auto end = frameNumber (*length);
    if (!rate || *rate == 0 || !end) {
	return std::nullopt;
    }
    auto playback = TimelinePlayback::Single;
    if (*end > 0) {
	if (*mode == "loop") {
	    playback = TimelinePlayback::Loop;
	} else if (*mode == "mirror") {
	    playback = TimelinePlayback::Mirror;
	}
    }
    TimelineEvents track {
	.fps = *rate,
	.length = *end,
	.playback = playback,
	.name = name != options->end () && name->is_string () ? name->get<std::string> () : std::string (),
	.startPaused = paused != options->end () && *paused == true,
	.events = {},
	.parentKey = {},
	.childKeys = {},
	.wrapLoop = options->contains ("wraploop") && (*options)["wraploop"] == true,
    };
    if (const auto parent = options->find ("parent"); parent != options->end () && parent->is_object ()) {
	if (const auto key = parent->find ("key"); key != parent->end () && key->is_string ()) {
	    track.parentKey = key->get<std::string> ();
	}
    }
    if (const auto children = options->find ("children"); children != options->end () && children->is_array ()) {
	for (const auto& child : *children) {
	    if (child.is_object () && child.contains ("key") && child["key"].is_string ()) {
		track.childKeys.push_back (child["key"].get<std::string> ());
	    }
	}
    }
    if (events == options->end () || events->empty ()) {
	return track.startPaused || !track.name.empty () || !track.parentKey.empty () || !track.childKeys.empty ()
	    ? std::optional { std::move (track) }
	    : std::nullopt;
    }
    track.events.reserve (events->size ());
    for (const auto& entry : *events) {
	const auto frame = entry.find ("frame");
	const auto name = entry.find ("name");
	if (frame == entry.end () || name == entry.end () || !name->is_string ()) {
	    return std::nullopt;
	}
	const auto number = frameNumber (*frame);
	if (!number || *number > *end) {
	    return std::nullopt;
	}
	track.events.push_back ({ *number, std::make_shared<const std::string> (entry.dump ()), *number });
    }
    UserSettingParser::orderTimelineEvents (track);
    return track;
}
}

void UserSettingParser::orderTimelineEvents (TimelineEvents& track) {
    std::stable_sort (track.events.begin (), track.events.end (), [] (const auto& a, const auto& b) {
	return a.frame < b.frame;
    });
    if (track.playback == TimelinePlayback::Mirror) {
	const auto forward = track.events.size ();
	for (size_t stop = forward; stop > 0;) {
	    const auto frame = track.events[stop - 1].frame;
	    size_t start = stop - 1;
	    while (start > 0 && track.events[start - 1].frame == frame) {
		--start;
	    }
	    if (frame != track.length) {
		for (size_t index = start; index < stop; ++index) {
		    auto event = track.events[index];
		    event.dueFrame = 2ULL * track.length - frame;
		    track.events.push_back (std::move (event));
		}
	    }
	    stop = start;
	}
    }
}

UserSettingUniquePtr UserSettingParser::parse (const json& data, const Properties& properties, bool expectColor) {
    auto value = DynamicValueParser::parse (data, properties, expectColor);
    PropertySharedPtr property;
    std::optional<ConditionInfo> condition = std::nullopt;

    if (data.is_object ()) {
	const auto user = data.optional ("user");

	if (user.has_value () && !user->is_null ()) {
	    std::string source;

	    if (const auto& it = *user; it.is_string ()) {
		source = it;
	    } else {
		condition = ConditionInfo {
		    .name = it.require<std::string> ("name", "Name for conditional setting must be present"),
		    .condition
		    = it.require<std::string> ("condition", "Condition for conditional setting must be present"),
		};

		source = condition.value ().name;
	    }

	    if (const auto propertyIt = properties.find (source); propertyIt != properties.end ()) {
		property = propertyIt->second;
	    }
	}
    }

    // TODO: This might need to be removed if it causes issues with default values
    // Connect to property if one is specified (this allows property overrides to propagate)
    if (property != nullptr) {
	if (condition.has_value ()) {
	    value->attachCondition (condition.value ());
	}

	value->connect (property.get ());
    }

    return std::make_unique<UserSetting> (UserSetting {
	.value = std::move (value),
	.property = property,
	.condition = condition,
	.timelineEvents = parseTimelineEvents (data),
    });
}
