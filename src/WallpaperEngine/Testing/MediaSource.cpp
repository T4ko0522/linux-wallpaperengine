#include "WallpaperEngine/Logging/Log.h"
#include "WallpaperEngine/Media/DBusMediaSource.h"

#include <dbus/dbus.h>

#include <chrono>
#include <iostream>
#include <memory>
#include <sstream>
#include <stdexcept>
#include <string_view>
#include <thread>

using namespace std::chrono_literals;
using WallpaperEngine::Media::DBusMediaSource;
using WallpaperEngine::Media::MediaSource;

namespace {
void require (bool condition, const char* message) {
    if (!condition) {
	throw std::runtime_error (message);
    }
}

void testMissingBus () {
    static std::ostringstream log;
    sLog.addError (&log);

    DBusMediaSource source (2s);
    const auto deadline = std::chrono::steady_clock::now () + 2s;
    while (log.str ().empty () && std::chrono::steady_clock::now () < deadline) {
	source.update ();
	std::this_thread::sleep_for (5ms);
    }
    require (!source.getMediaInfo ().available, "Media should be unavailable without a session bus");
    require (log.str ().find ("MPRIS") != std::string::npos, "The missing session bus should be diagnosed");
}

class TestPlayer {
public:
    enum class PositionReply { Malformed, Normal, Unresponsive };

    TestPlayer () : m_connection (dbus_bus_get_private (DBUS_BUS_SESSION, nullptr)) {
	require (m_connection != nullptr, "Could not connect the test MPRIS service");
	dbus_connection_set_exit_on_disconnect (m_connection, false);
	require (
	    dbus_bus_request_name (m_connection, "org.mpris.MediaPlayer2.fixture", 0, nullptr)
		== DBUS_REQUEST_NAME_REPLY_PRIMARY_OWNER,
	    "Could not register the test MPRIS service"
	);
    }

    ~TestPlayer () {
	dbus_connection_close (m_connection);
	dbus_connection_unref (m_connection);
    }

    void pump () {
	dbus_connection_read_write (m_connection, 0);
	while (auto* request = dbus_connection_pop_message (m_connection)) {
	    if (dbus_message_is_method_call (request, "org.freedesktop.DBus.Properties", "Get")) {
		replyTo (request);
	    }
	    dbus_message_unref (request);
	}
    }

    std::string trackId = "/fixture/first";
    void emitMetadataChanged () {
	auto* signal = dbus_message_new_signal (
	    "/org/mpris/MediaPlayer2", "org.freedesktop.DBus.Properties", "PropertiesChanged"
	);
	DBusMessageIter args, changed, entry, variant, invalidated;
	dbus_message_iter_init_append (signal, &args);
	const char* interface = "org.mpris.MediaPlayer2.Player";
	const char* metadata = "Metadata";
	dbus_message_iter_append_basic (&args, DBUS_TYPE_STRING, &interface);
	dbus_message_iter_open_container (&args, DBUS_TYPE_ARRAY, "{sv}", &changed);
	dbus_message_iter_open_container (&changed, DBUS_TYPE_DICT_ENTRY, nullptr, &entry);
	dbus_message_iter_append_basic (&entry, DBUS_TYPE_STRING, &metadata);
	dbus_message_iter_open_container (&entry, DBUS_TYPE_VARIANT, "a{sv}", &variant);
	appendMetadata (variant);
	dbus_message_iter_close_container (&entry, &variant);
	dbus_message_iter_close_container (&changed, &entry);
	dbus_message_iter_close_container (&args, &changed);
	dbus_message_iter_open_container (&args, DBUS_TYPE_ARRAY, "s", &invalidated);
	dbus_message_iter_close_container (&args, &invalidated);
	dbus_connection_send (m_connection, signal, nullptr);
	dbus_connection_flush (m_connection);
	dbus_message_unref (signal);
    }

    PositionReply positionReply = PositionReply::Malformed;
    int positionRequests = 0;

private:
    void appendMetadata (DBusMessageIter& variant) {
	DBusMessageIter dict, entry, value;
	const char* key = "xesam:title";
	const char* title = "Fixture track";
	dbus_message_iter_open_container (&variant, DBUS_TYPE_ARRAY, "{sv}", &dict);
	dbus_message_iter_open_container (&dict, DBUS_TYPE_DICT_ENTRY, nullptr, &entry);
	dbus_message_iter_append_basic (&entry, DBUS_TYPE_STRING, &key);
	dbus_message_iter_open_container (&entry, DBUS_TYPE_VARIANT, "s", &value);
	dbus_message_iter_append_basic (&value, DBUS_TYPE_STRING, &title);
	dbus_message_iter_close_container (&entry, &value);
	dbus_message_iter_close_container (&dict, &entry);
	if (!trackId.empty ()) {
	    key = "mpris:trackid";
	    const char* path = trackId.c_str ();
	    dbus_message_iter_open_container (&dict, DBUS_TYPE_DICT_ENTRY, nullptr, &entry);
	    dbus_message_iter_append_basic (&entry, DBUS_TYPE_STRING, &key);
	    dbus_message_iter_open_container (&entry, DBUS_TYPE_VARIANT, "o", &value);
	    dbus_message_iter_append_basic (&value, DBUS_TYPE_OBJECT_PATH, &path);
	    dbus_message_iter_close_container (&entry, &value);
	    dbus_message_iter_close_container (&dict, &entry);
	}
	dbus_message_iter_close_container (&variant, &dict);
    }
    void replyTo (DBusMessage* request) {
	const char* interface = nullptr;
	const char* property = nullptr;
	require (
	    dbus_message_get_args (
		request, nullptr, DBUS_TYPE_STRING, &interface, DBUS_TYPE_STRING, &property, DBUS_TYPE_INVALID
	    ),
	    "Invalid Get request from media source"
	);
	require (std::string_view (interface) == "org.mpris.MediaPlayer2.Player", "Unexpected player interface");
	const std::string_view name (property);
	if (name == "Position") {
	    ++positionRequests;
	    if (positionReply == PositionReply::Unresponsive) {
		return;
	    }
	}

	auto* reply = dbus_message_new_method_return (request);
	DBusMessageIter args, variant;
	dbus_message_iter_init_append (reply, &args);
	if (name == "Position" && positionReply == PositionReply::Normal) {
	    const dbus_int64_t position = 1'234'567;
	    dbus_message_iter_open_container (&args, DBUS_TYPE_VARIANT, "x", &variant);
	    dbus_message_iter_append_basic (&variant, DBUS_TYPE_INT64, &position);
	} else if (name == "Metadata") {
	    dbus_message_iter_open_container (&args, DBUS_TYPE_VARIANT, "a{sv}", &variant);
	    appendMetadata (variant);
	} else {
	    const char* value = name == "PlaybackStatus" ? "Playing" : "not a numeric position";
	    dbus_message_iter_open_container (&args, DBUS_TYPE_VARIANT, "s", &variant);
	    dbus_message_iter_append_basic (&variant, DBUS_TYPE_STRING, &value);
	}
	dbus_message_iter_close_container (&args, &variant);
	dbus_connection_send (m_connection, reply, nullptr);
	dbus_connection_flush (m_connection);
	dbus_message_unref (reply);
    }

    DBusConnection* m_connection;
};

void testSessionBus () {
    auto source = std::make_unique<DBusMediaSource> (200ms);
    bool receivedMetadata = false;
    auto unregister = source->addMetadataListener ([&] (const MediaSource::MediaInfo& info) {
	receivedMetadata |= info.title == "Fixture track";
    });
    std::unique_ptr<TestPlayer> player;

    auto updateFor = [&] (auto duration) {
	const auto deadline = std::chrono::steady_clock::now () + duration;
	do {
	    if (player) {
		player->pump ();
	    }
	    const auto before = std::chrono::steady_clock::now ();
	    source->update ();
	    require (std::chrono::steady_clock::now () - before < 100ms, "A D-Bus request blocked the update loop");
	    std::this_thread::sleep_for (5ms);
	} while (std::chrono::steady_clock::now () < deadline);
    };

    updateFor (100ms);
    player = std::make_unique<TestPlayer> ();
    updateFor (800ms);
    require (source->getMediaInfo ().available && receivedMetadata, "A player starting late was not detected");
    require (source->getMediaInfo ().position == 0, "An invalid position reply changed the published position");
    require (player->positionRequests >= 2 && player->positionRequests <= 4, "Position queries ignored the interval");

    require (source->getMediaInfo ().trackId == "/fixture/first", "The MPRIS object-path track identity was not read");
    player->trackId = "/fixture/second";
    player->emitMetadataChanged ();
    updateFor (150ms);
    require (
	source->getMediaInfo ().trackId == "/fixture/second", "A same-title track identity change was not published"
    );
    player->trackId.clear ();
    player->emitMetadataChanged ();
    updateFor (150ms);
    require (source->getMediaInfo ().trackId.empty (), "Missing track identity retained the previous track");

    player->positionReply = TestPlayer::PositionReply::Normal;
    updateFor (550ms);
    require (source->getMediaInfo ().position == 1'234'567, "A valid position reply was not published");

    player->positionReply = TestPlayer::PositionReply::Unresponsive;
    const auto requests = player->positionRequests;
    updateFor (750ms);
    require (player->positionRequests > requests, "The unresponsive player was not queried");
    require (source->getMediaInfo ().position == 1'234'567, "A missing reply replaced the last position");

    player.reset ();
    updateFor (750ms);
    require (
	!source->getMediaInfo ().available && source->getMediaInfo ().title.empty (), "A departed player stayed active"
    );

    player = std::make_unique<TestPlayer> ();
    player->positionReply = TestPlayer::PositionReply::Unresponsive;
    const auto deadline = std::chrono::steady_clock::now () + 2s;
    while (player->positionRequests == 0 && std::chrono::steady_clock::now () < deadline) {
	updateFor (5ms);
    }
    require (player->positionRequests > 0, "The restarted player was not detected");

    unregister ();
    const auto before = std::chrono::steady_clock::now ();
    source.reset ();
    require (std::chrono::steady_clock::now () - before < 750ms, "An unresponsive player prevented shutdown");
}
}

int main (int argc, char** argv) {
    try {
	if (argc == 2 && std::string_view (argv[1]) == "--no-bus") {
	    testMissingBus ();
	} else {
	    require (argc == 1, "Expected --no-bus or no argument");
	    testSessionBus ();
	}
    } catch (const std::exception& error) {
	std::cerr << error.what () << '\n';
	return 1;
    }
}
