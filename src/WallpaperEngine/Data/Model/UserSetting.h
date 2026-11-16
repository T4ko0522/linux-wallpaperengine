#pragma once

#include <cstdint>
#include <memory>
#include <string>
#include <vector>
#include <optional>

#include "DynamicValue.h"
#include "Types.h"

namespace WallpaperEngine::Data::Model {
struct TimelineEvent {
    uint32_t frame;
    std::shared_ptr<const std::string> payload;
    uint64_t dueFrame;
};

enum class TimelinePlayback { Single, Loop, Mirror };

struct TimelineEvents {
    uint32_t fps;
    uint32_t length;
    TimelinePlayback playback;
    std::string name;
    bool startPaused;
    std::vector<TimelineEvent> events;
    std::string parentKey;
    std::vector<std::string> childKeys;
    bool wrapLoop;
    bool hasVisibilityKeys = false;
};

struct UserSetting {
    /**
     * The value of this setting, can be a few different things:
     * - a value connected to the property
     * - a default value
     * - a static value
     */
    DynamicValueUniquePtr value;
    /** The property this setting takes the value from (if specified) */
    PropertySharedPtr property;
    /** Condition required for this setting, this should be possible to run in JS' V8 */
    std::optional<ConditionInfo> condition;
    std::optional<TimelineEvents> timelineEvents;
};
} // namespace WallpaperEngine::Data::Model
