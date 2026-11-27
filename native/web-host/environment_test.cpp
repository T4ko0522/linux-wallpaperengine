#include "environment.h"
#include <cassert>
#include <stdexcept>
#include <string>
#include <vector>

using Json = nlohmann::json;
using web_host::Environment;

namespace {
Json decode (const std::string& literal) {
    return Json::parse (Json::parse (literal).get<std::string> ());
}

void audio_updates_do_not_resend_retained_media () {
    const Json thumbnail = { { "thumbnail", "data:image/png;base64," + std::string (16000, 'A') } };
    const Json audio = std::vector<double> (128, 0.25);
    Environment environment;
    environment.merge ({ { "media", thumbnail } });
    assert (environment.pending ());
    assert (decode (environment.take_snapshot ()).at ("media") == thumbnail);
    assert (!environment.pending ());

    const Json update = { { "audio", audio } };
    for (int i = 0; i < 2; ++i) {
	environment.merge (update);
	assert (environment.pending ());
	assert (decode (environment.take_update ()) == update);
	assert (!environment.pending ());
    }
}

void pending_media_keeps_the_latest_fields_and_replays_audio () {
    const Json audio = std::vector<double> (128, 0.5);
    const Json titles = { { "properties", { { "title", R"(second \" title)" } } } };
    const Json preceding = { { "thumbnail", "old" }, { "playback", { { "state", 1 } } } };
    Environment environment;
    environment.merge ({ { "audio", audio }, { "media", preceding } });
    environment.take_snapshot ();
    environment.merge ({ { "media", { { "properties", { { "title", "first" } } } } } });
    environment.merge ({ { "media", titles } });
    environment.merge ({ { "media", { { "thumbnail", "" } } } });

    auto media = titles;
    media["thumbnail"] = "";
    const Json expected_update = { { "audio", audio }, { "media", media } };
    assert (decode (environment.take_update ()) == expected_update);
    assert (!environment.pending ());

    media["playback"] = preceding.at ("playback");
    const Json expected_snapshot = { { "audio", audio }, { "media", media } };
    assert (decode (environment.take_snapshot ()) == expected_snapshot);
    assert (!environment.pending ());
}

void invalid_media_does_not_update_the_snapshot () {
    Environment environment;
    const Json audio = std::vector<double> (128, 0.25);
    const Json expected = { { "audio", audio } };
    environment.merge (expected);
    environment.take_snapshot ();
    bool rejected = false;
    try {
	environment.merge ({ { "audio", nullptr }, { "media", Json::array () } });
    } catch (const std::runtime_error&) {
	rejected = true;
    }
    assert (rejected);
    assert (!environment.pending ());
    assert (decode (environment.take_snapshot ()) == expected);
}
}

int main () {
    audio_updates_do_not_resend_retained_media ();
    pending_media_keeps_the_latest_fields_and_replays_audio ();
    invalid_media_does_not_update_the_snapshot ();
}
