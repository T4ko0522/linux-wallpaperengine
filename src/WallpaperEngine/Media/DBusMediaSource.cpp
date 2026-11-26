#include "DBusMediaSource.h"

#include "WallpaperEngine/Data/Utils/ScopeGuard.h"
#include "WallpaperEngine/Logging/Log.h"

#include <dbus/dbus.h>

#include <algorithm>
#include <string_view>
#include <utility>

using namespace WallpaperEngine::Media;

namespace {
using namespace std::chrono_literals;
using Clock = std::chrono::steady_clock;
using WallpaperEngine::Data::Utils::ScopeGuard;
using MediaInfo = MediaSource::MediaInfo;

constexpr char PLAYER_INTERFACE[] = "org.mpris.MediaPlayer2.Player";
constexpr char PLAYER_PATH[] = "/org/mpris/MediaPlayer2";
constexpr char PROPERTIES_INTERFACE[] = "org.freedesktop.DBus.Properties";
constexpr std::string_view SERVICE_PREFIX = "org.mpris.MediaPlayer2.";
constexpr int REPLY_TIMEOUT_MS = 250;
constexpr auto MAX_WAIT = 100ms;

using Message = std::unique_ptr<DBusMessage, decltype (&dbus_message_unref)>;
using Value = std::optional<DBusMessageIter>;

Message call (
    DBusConnection* connection, const char* service, const char* path, const char* interface, const char* method,
    const char* property = nullptr
) {
    Message request (dbus_message_new_method_call (service, path, interface, method), dbus_message_unref);
    const char* playerInterface = PLAYER_INTERFACE;
    if (!request) {
	return { nullptr, dbus_message_unref };
    }
    if (property
	&& !dbus_message_append_args (
	    request.get (), DBUS_TYPE_STRING, &playerInterface, DBUS_TYPE_STRING, &property, DBUS_TYPE_INVALID
	)) {
	return { nullptr, dbus_message_unref };
    }

    return {
	dbus_connection_send_with_reply_and_block (connection, request.get (), REPLY_TIMEOUT_MS, nullptr),
	dbus_message_unref,
    };
}

Message getProperty (DBusConnection* connection, const char* service, const char* property) {
    return call (connection, service, PLAYER_PATH, PROPERTIES_INTERFACE, "Get", property);
}

Value containedValue (Value iter, int type) {
    if (!iter || dbus_message_iter_get_arg_type (&*iter) != type) {
	return std::nullopt;
    }
    DBusMessageIter value;
    dbus_message_iter_recurse (&*iter, &value);
    return value;
}

Value propertyValue (const Message& reply) {
    if (reply && dbus_message_has_signature (reply.get (), "v")) {
	DBusMessageIter iter;
	dbus_message_iter_init (reply.get (), &iter);
	return containedValue (iter, DBUS_TYPE_VARIANT);
    }
    return std::nullopt;
}

std::string_view stringValue (Value iter) {
    if (!iter || dbus_message_iter_get_arg_type (&*iter) != DBUS_TYPE_STRING) {
	return {};
    }
    const char* value = nullptr;
    dbus_message_iter_get_basic (&*iter, &value);
    return value;
}

std::string_view objectPathValue (Value iter) {
    if (!iter || dbus_message_iter_get_arg_type (&*iter) != DBUS_TYPE_OBJECT_PATH) {
	return {};
    }
    const char* value = nullptr;
    dbus_message_iter_get_basic (&*iter, &value);
    return value;
}

std::optional<dbus_int64_t> integerValue (Value iter) {
    if (!iter || dbus_message_iter_get_arg_type (&*iter) != DBUS_TYPE_INT64) {
	return std::nullopt;
    }
    dbus_int64_t value = 0;
    dbus_message_iter_get_basic (&*iter, &value);
    return value;
}

std::optional<MediaSource::PlaybackState> playbackState (Value iter) {
    const auto value = stringValue (iter);
    if (value == "Playing") {
	return MediaSource::Playing;
    }
    if (value == "Paused") {
	return MediaSource::Paused;
    }
    if (value == "Stopped") {
	return MediaSource::Stopped;
    }
    return std::nullopt;
}

bool isPropertyArray (Value iter) {
    return iter && dbus_message_iter_get_arg_type (&*iter) == DBUS_TYPE_ARRAY
	&& dbus_message_iter_get_element_type (&*iter) == DBUS_TYPE_DICT_ENTRY;
}

template <typename Visitor> void visitProperties (Value array, Visitor visit) {
    auto dict = *containedValue (array, DBUS_TYPE_ARRAY);
    while (dbus_message_iter_get_arg_type (&dict) == DBUS_TYPE_DICT_ENTRY) {
	auto entry = *containedValue (dict, DBUS_TYPE_DICT_ENTRY);
	const auto key = stringValue (entry);
	dbus_message_iter_next (&entry);
	visit (key, containedValue (entry, DBUS_TYPE_VARIANT));
	dbus_message_iter_next (&dict);
    }
}

void setMetadata (MediaInfo& info, Value metadata) {
    if (!isPropertyArray (metadata)) {
	return;
    }

    // Metadata is a complete track dictionary. Remove fields absent from the new track.
    info.title.clear ();
    info.artist.clear ();
    info.album.clear ();
    info.trackId.clear ();
    info.url.reset ();
    info.duration = 0;
    visitProperties (metadata, [&] (std::string_view key, Value value) {
	if (key == "xesam:title") {
	    info.title = stringValue (value);
	} else if (key == "xesam:artist") {
	    info.artist = stringValue (containedValue (value, DBUS_TYPE_ARRAY));
	} else if (key == "xesam:album") {
	    info.album = stringValue (value);
	} else if (key == "mpris:trackid") {
	    info.trackId = objectPathValue (value);
	} else if (key == "mpris:artUrl") {
	    const auto url = stringValue (value);
	    if (!url.empty ()) {
		info.url = url;
	    }
	} else if (key == "mpris:length") {
	    info.duration = integerValue (value).value_or (0);
	}
    });
}

class MprisSession {
public:
    explicit MprisSession (DBusConnection* connection) : m_connection (connection) {
	dbus_bus_add_match (
	    m_connection,
	    "type='signal',path='/org/mpris/MediaPlayer2',interface='org.freedesktop.DBus.Properties',"
	    "member='PropertiesChanged',arg0='org.mpris.MediaPlayer2.Player'",
	    nullptr
	);
	dbus_bus_add_match (
	    m_connection,
	    "type='signal',sender='org.freedesktop.DBus',path='/org/freedesktop/DBus',interface='org.freedesktop.DBus',"
	    "member='NameOwnerChanged',arg0namespace='org.mpris.MediaPlayer2'",
	    nullptr
	);
    }

    [[nodiscard]] const MediaInfo& info () const { return m_info; }

    void poll (std::stop_token stop) {
	if (m_owner.empty () || !m_preferredOwner.empty ()) {
	    discoverPlayer (stop);
	}
	if (m_owner.empty () || stop.stop_requested ()) {
	    return;
	}

	const auto position = getProperty (m_connection, m_owner.c_str (), "Position");
	if (const auto value = integerValue (propertyValue (position)); value && *value >= 0) {
	    m_info.position = *value;
	}
    }

    void handleMessage (DBusMessage* message) {
	if (dbus_message_is_signal (message, DBUS_INTERFACE_DBUS, "NameOwnerChanged")
	    && dbus_message_has_sender (message, DBUS_SERVICE_DBUS)) {
	    const char* name = nullptr;
	    const char* previousOwner = nullptr;
	    const char* newOwner = nullptr;
	    if (!dbus_message_get_args (
		    message, nullptr, DBUS_TYPE_STRING, &name, DBUS_TYPE_STRING, &previousOwner, DBUS_TYPE_STRING,
		    &newOwner, DBUS_TYPE_INVALID
		)
		|| !std::string_view (name).starts_with (SERVICE_PREFIX)) {
		return;
	    }
	    if (m_service == name && m_owner == previousOwner) {
		m_owner.clear ();
		m_service.clear ();
		m_info = {};
	    }
	    if (*newOwner) {
		m_preferredOwner = newOwner;
	    }
	    return;
	}

	const char* sender = dbus_message_get_sender (message);
	if (!sender || !dbus_message_is_signal (message, PROPERTIES_INTERFACE, "PropertiesChanged")
	    || !dbus_message_has_path (message, PLAYER_PATH) || !dbus_message_has_signature (message, "sa{sv}as")) {
	    return;
	}

	DBusMessageIter args;
	dbus_message_iter_init (message, &args);
	if (stringValue (args) != PLAYER_INTERFACE) {
	    return;
	}
	dbus_message_iter_next (&args);
	visitProperties (args, [&] (std::string_view key, Value value) {
	    if (key == "Metadata" && m_owner == sender) {
		setMetadata (m_info, value);
	    } else if (key == "PlaybackStatus") {
		if (const auto state = playbackState (value)) {
		    if (m_owner == sender) {
			m_info.playbackState = *state;
		    } else if (*state == MediaSource::Playing) {
			m_preferredOwner = sender;
		    }
		}
	    }
	});
    }

private:
    void discoverPlayer (std::stop_token stop) {
	const auto preferredOwner = std::exchange (m_preferredOwner, {});
	const auto names = call (m_connection, DBUS_SERVICE_DBUS, DBUS_PATH_DBUS, DBUS_INTERFACE_DBUS, "ListNames");
	if (!names || !dbus_message_has_signature (names.get (), "as")) {
	    return;
	}

	DBusMessageIter args;
	dbus_message_iter_init (names.get (), &args);
	std::string service;
	std::string owner;
	for (auto iter = *containedValue (args, DBUS_TYPE_ARRAY);
	     !stop.stop_requested () && dbus_message_iter_get_arg_type (&iter) == DBUS_TYPE_STRING;
	     dbus_message_iter_next (&iter)) {
	    const auto name = stringValue (iter);
	    if (!name.starts_with (SERVICE_PREFIX)) {
		continue;
	    }

	    const auto status = getProperty (m_connection, name.data (), "PlaybackStatus");
	    if (playbackState (propertyValue (status)) != MediaSource::Playing) {
		continue;
	    }
	    const char* sender = dbus_message_get_sender (status.get ());
	    if (!sender) {
		continue;
	    }
	    if (owner.empty () || sender == preferredOwner || (m_owner == sender && owner != preferredOwner)) {
		service = name;
		owner = sender;
	    }
	    if (preferredOwner.empty () || owner == preferredOwner) {
		break;
	    }
	}
	if (owner.empty () || owner == m_owner || stop.stop_requested ()) {
	    return;
	}

	m_service = std::move (service);
	m_owner = std::move (owner);
	m_info = {};
	m_info.available = true;
	m_info.playbackState = MediaSource::Playing;
	const auto metadata = getProperty (m_connection, m_owner.c_str (), "Metadata");
	setMetadata (m_info, propertyValue (metadata));
    }

    DBusConnection* m_connection;
    std::string m_service;
    std::string m_owner;
    std::string m_preferredOwner;
    MediaInfo m_info;
};
}

DBusMediaSource::DBusMediaSource (std::chrono::milliseconds updateInterval, Diagnostic diagnostic) :
    m_diagnostic (std::move (diagnostic)) {
    if (!dbus_threads_init_default ()) {
	m_pendingError = "could not initialize D-Bus";
	return;
    }
    m_worker = std::jthread ([this, updateInterval] (std::stop_token stop) { run (stop, updateInterval); });
}

void DBusMediaSource::run (std::stop_token stop, std::chrono::milliseconds updateInterval) {
    DBusError error = DBUS_ERROR_INIT;
    ScopeGuard freeError ([&error] { dbus_error_free (&error); });
    auto* connection = dbus_bus_get_private (DBUS_BUS_SESSION, &error);
    if (!connection) {
	const std::scoped_lock lock (m_pendingMutex);
	m_pendingError = error.message ? error.message : "could not connect";
	return;
    }
    ScopeGuard closeConnection ([connection] {
	dbus_connection_close (connection);
	dbus_connection_unref (connection);
    });
    dbus_connection_set_exit_on_disconnect (connection, false);

    MprisSession session (connection);
    MediaInfo published;
    auto nextUpdate = Clock::now ();
    while (!stop.stop_requested () && dbus_connection_get_is_connected (connection)) {
	for (int i = 0; i < 64 && !stop.stop_requested (); ++i) {
	    const Message message (dbus_connection_pop_message (connection), dbus_message_unref);
	    if (!message) {
		break;
	    }
	    session.handleMessage (message.get ());
	}
	if (Clock::now () >= nextUpdate && !stop.stop_requested ()) {
	    session.poll (stop);
	    nextUpdate = Clock::now () + updateInterval;
	}
	if (published != session.info ()) {
	    published = session.info ();
	    const std::scoped_lock lock (m_pendingMutex);
	    m_pendingInfo = published;
	}

	// Bound the idle wait so shutdown does not wait for the next position poll.
	if (stop.stop_requested ()) {
	    return;
	}
	const auto wait
	    = std::clamp (std::chrono::ceil<std::chrono::milliseconds> (nextUpdate - Clock::now ()), 0ms, MAX_WAIT);
	dbus_connection_read_write (connection, static_cast<int> (wait.count ()));
    }

    if (!stop.stop_requested ()) {
	const std::scoped_lock lock (m_pendingMutex);
	m_pendingError = "session bus disconnected";
	m_pendingInfo = MediaInfo {};
    }
}

void DBusMediaSource::update () { refresh (); }

bool DBusMediaSource::refresh () {
    std::optional<MediaInfo> info;
    std::optional<std::string> error;
    {
	const std::scoped_lock lock (m_pendingMutex);
	info.swap (m_pendingInfo);
	error.swap (m_pendingError);
    }
    if (error) {
	if (m_diagnostic) {
	    m_diagnostic (*error);
	} else {
	    sLog.error ("MPRIS unavailable: ", *error);
	}
    }
    if (info) {
	publishMediaInfo (std::move (*info));
    }
    return info.has_value ();
}
