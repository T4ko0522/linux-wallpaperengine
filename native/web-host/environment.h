#pragma once
#include <nlohmann/json.hpp>
#include <stdexcept>
#include <string>

namespace web_host {
class Environment {
public:
    void merge (const nlohmann::json& update) {
	if (!update.is_object ()) {
	    throw std::runtime_error ("invalid environment");
	}
	const auto media = update.find ("media");
	if (media != update.end () && !media->is_object ()) {
	    throw std::runtime_error ("invalid media environment");
	}

	for (const auto& [name, value] : update.items ()) {
	    if (name == "media") {
		state_["media"].update (value);
		pending_media_.update (value);
	    } else {
		state_[name] = value;
	    }
	}
	pending_ = true;
    }

    bool pending () const { return pending_; }
    std::string take_snapshot () { return take_payload (state_); }
    std::string take_update () {
	auto update = nlohmann::json::object ();
	const auto audio = state_.find ("audio");
	if (audio != state_.end ()) {
	    // Even a media-only update repeats the latest audio notification.
	    update["audio"] = *audio;
	}
	if (!pending_media_.empty ()) {
	    update["media"] = pending_media_;
	}
	return take_payload (update);
    }

private:
    std::string take_payload (const nlohmann::json& payload) {
	auto literal = nlohmann::json (payload.dump (-1, ' ', true)).dump (-1, ' ', true);
	pending_media_.clear ();
	pending_ = false;
	return literal;
    }

    nlohmann::json state_ = nlohmann::json::object ();
    nlohmann::json pending_media_ = nlohmann::json::object ();
    bool pending_ = false;
};
}
