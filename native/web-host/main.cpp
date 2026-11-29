#include "api.h"
#include "assets.h"
#include "dma_paint.h"
#include "environment.h"
#include "image_pool.h"
#include "include/base/cef_compiler_specific.h"
#include "include/cef_app.h"
#include "include/cef_audio_handler.h"
#include "include/cef_browser.h"
#include "include/cef_client.h"
#include "include/cef_devtools_message_observer.h"
#include "include/cef_jsdialog_handler.h"
#include "include/cef_parser.h"
#include "include/cef_origin_whitelist.h"
#include "include/cef_permission_handler.h"
#include "include/cef_render_process_handler.h"
#include "include/cef_resource_handler.h"
#include "include/cef_scheme.h"
#include "include/cef_v8.h"
#include "include/cef_values.h"
#include "pcm.h"
#include "session_wake.h"
#include "supervisor.h"
#include <algorithm>
#include <array>
#include <cerrno>
#include <chrono>
#include <cstdlib>
#include <cstring>
#include <fcntl.h>
#include <filesystem>
#include <iostream>
#include <memory>
#include <nlohmann/json.hpp>
#include <optional>
#include <poll.h>
#include <stdexcept>
#include <sys/socket.h>
#include <thread>
#include <unistd.h>
#include <utility>
#include <vector>

namespace {
using Json = nlohmann::json;
namespace fs = std::filesystem;
constexpr size_t max_message = 65536;

class Channel {
public:
    explicit Channel (int fd) : fd_ (fd) {
	if (fcntl (fd_, F_SETFL, fcntl (fd_, F_GETFL) | O_NONBLOCK) < 0) {
	    throw std::runtime_error ("control fcntl failed");
	}
    }
    int pcmFd () const { return descriptors_.pcmFd (); }
    void closePcmFd () { descriptors_.closePcm (); }
    std::shared_ptr<web_host::WakeSignal> wake () const { return descriptors_.wake (); }
    std::optional<Json> receive () {
	if (input_.size () >= 4) {
	    uint32_t len;
	    std::memcpy (&len, input_.data (), 4);
	    if (len == 0 || len > max_message) {
		throw std::runtime_error ("control length invalid");
	    }
	    if (input_.size () >= len + 4) {
		auto value = Json::parse (input_.begin () + 4, input_.begin () + 4 + len);
		input_.erase (input_.begin (), input_.begin () + 4 + len);
		if (!value.is_object ()) {
		    throw std::runtime_error ("control must be object");
		}
		return value;
	    }
	}
	std::array<uint8_t, 4096> buffer;
	const auto room = max_message + 4 - input_.size ();
	if (!room) {
	    throw std::runtime_error ("control queue exhausted");
	}
	// Isolate the first byte of the init frame, the only byte that may carry an FD.
	const auto limit = first_byte_ ? 1 : std::min (room, buffer.size ());
	iovec data { buffer.data (), limit };
	alignas (cmsghdr) std::array<char, CMSG_SPACE (sizeof (int) * 2)> ancillary {};
	msghdr message {};
	message.msg_iov = &data;
	message.msg_iovlen = 1;
	message.msg_control = ancillary.data ();
	message.msg_controllen = ancillary.size ();
	const auto n = recvmsg (fd_, &message, MSG_DONTWAIT | MSG_CMSG_CLOEXEC);
	if (n == 0) {
	    throw std::runtime_error ("parent disconnected");
	}
	if (n < 0) {
	    if (errno == EAGAIN || errno == EWOULDBLOCK || errno == EINTR) {
		return {};
	    }
	    throw std::runtime_error ("control read failed");
	}
	descriptors_.receive (message, first_byte_);
	first_byte_ = false;
	input_.insert (input_.end (), buffer.begin (), buffer.begin () + n);
	return {}; // bounded work; next tick parses the accumulated packet
    }
    void send (const Json& value) {
	const auto body = value.dump ();
	const uint32_t size = body.size ();
	if (size > max_message || output_.size () + size + 4 > max_message + 4) {
	    {
		failed_ = true;
		return;
	    }
	}
	const auto* bytes = reinterpret_cast<const uint8_t*> (&size);
	output_.insert (output_.end (), bytes, bytes + 4);
	output_.insert (output_.end (), body.begin (), body.end ());
    }
    void flush () {
	if (failed_) {
	    throw std::runtime_error ("event queue exhausted");
	}
	if (output_.empty ()) {
	    return;
	}
	const auto n = ::send (fd_, output_.data (), output_.size (), MSG_DONTWAIT | MSG_NOSIGNAL);
	if (n > 0) {
	    output_.erase (output_.begin (), output_.begin () + n);
	} else if (n < 0 && errno != EAGAIN && errno != EWOULDBLOCK && errno != EINTR) {
	    throw std::runtime_error ("event write failed");
	}
    }

private:
    int fd_;
    web_host::SessionDescriptors descriptors_;
    std::vector<uint8_t> input_, output_;
    bool first_byte_ = true, failed_ = false;
};
uint64_t integer (const Json& value, const char* key, uint64_t limit) {
    if (!value.contains (key) || !value[key].is_number_unsigned ()) {
	throw std::runtime_error (std::string ("invalid integer: ") + key);
    }
    auto n = value[key].get<uint64_t> ();
    if (n > limit) {
	throw std::runtime_error (std::string ("integer out of range: ") + key);
    }
    return n;
}
std::string string (const Json& value, const char* key, size_t limit = 4096) {
    if (!value.contains (key) || !value[key].is_string ()) {
	throw std::runtime_error (std::string ("invalid string: ") + key);
    }
    auto text = value[key].get<std::string> ();
    if (text.size () > limit || text.find ('\0') != std::string::npos) {
	throw std::runtime_error ("string too large or contains NUL");
    }
    return text;
}
// Decode only the URL path; AssetRoot opens it beneath its retained directory FD.
std::string asset_path (const std::string& url, bool fileScheme = false) {
    CefURLParts parts;
    if (!CefParseURL (url, parts)
	|| CefString (&parts.scheme).ToString () != (fileScheme ? "file" : "wp")
	|| CefString (&parts.host).ToString () != (fileScheme ? "" : "root")) {
	throw std::runtime_error ("invalid wallpaper URL");
    }
    auto path = CefURIDecode (
		    CefString (&parts.path), false,
		    static_cast<cef_uri_unescape_rule_t> (
			UU_SPACES | UU_URL_SPECIAL_CHARS_EXCEPT_PATH_SEPARATORS | UU_PATH_SEPARATORS
		    )
    )
		    .ToString ();
    if (path.empty () || path.front () != '/') {
	throw std::runtime_error ("invalid asset path");
    }
    return path.substr (1);
}
bool valid_property_path (std::string_view path) {
    if (path.empty () || path.front () == '/' || path.find ('\0') != path.npos) {
	return false;
    }
    for (;;) {
	const auto slash = path.find ('/');
	const auto part = path.substr (0, slash);
	if (part.empty () || part == "." || part == "..") {
	    return false;
	}
	if (slash == path.npos) {
	    return true;
	}
	path.remove_prefix (slash + 1);
    }
}
class Resource final : public CefResourceHandler {
public:
    Resource (web_host::AssetFile file, const std::string& path) : file_ (std::move (file)) {
	auto extension = fs::path (path).extension ().string ();
	if (!extension.empty ()) {
	    extension.erase (0, 1);
	}
	mime_ = CefGetMimeType (extension);
	if (mime_.empty ()) {
	    mime_ = "application/octet-stream";
	}
    }
    Resource () = default;
    bool Open (CefRefPtr<CefRequest>, bool& handle_request, CefRefPtr<CefCallback>) override {
	handle_request = true;
	return true;
    }
    void GetResponseHeaders (CefRefPtr<CefResponse> response, int64_t& length, CefString&) override {
	if (!file_) {
	    response->SetStatus (404);
	    response->SetError (ERR_FILE_NOT_FOUND);
	    length = 0;
	    return;
	}
	response->SetStatus (200);
	response->SetMimeType (mime_);
	length = file_->size ();
	response->SetHeaderByName ("Permissions-Policy", "clipboard-read=(), clipboard-write=()", true);
    }
    bool Read (void* out, int count, int& read, CefRefPtr<CefResourceReadCallback>) override {
	read = 0;
	if (!file_ || count <= 0) {
	    return false;
	}
	try {
	    read = file_->read (out, count);
	    return read > 0;
	} catch (const std::exception&) {
	    read = ERR_FAILED;
	    return false;
	}
    }
    void Cancel () override { }

private:
    std::optional<web_host::AssetFile> file_;
    std::string mime_;
    IMPLEMENT_REFCOUNTING (Resource);
};
class Factory final : public CefSchemeHandlerFactory {
public:
    struct PropertyAsset {
	std::shared_ptr<web_host::AssetRoot> root;
	std::shared_ptr<web_host::AssetFile> file;
	std::string name;
    };
    Factory (std::shared_ptr<web_host::AssetRoot> root, std::vector<PropertyAsset> assets, bool fileScheme = false) :
	root_ (std::move (root)), assets_ (std::move (assets)), fileScheme_ (fileScheme) { }
    CefRefPtr<CefResourceHandler>
    Create (CefRefPtr<CefBrowser>, CefRefPtr<CefFrame> frame, const CefString&, CefRefPtr<CefRequest> request) override {
	try {
	    if (fileScheme_ && (!frame || !frame->GetURL ().ToString ().starts_with ("wp://root/"))) {
		throw std::runtime_error ("invalid property asset origin");
	    }
	    auto path = asset_path (request->GetURL (), fileScheme_);
	    constexpr std::string_view prefix = "__lwe_property/";
	    if (!assets_.empty () && path.starts_with (prefix)) {
		if (!frame || !frame->GetURL ().ToString ().starts_with ("wp://root/")) {
		    throw std::runtime_error ("invalid property asset origin");
		}
		for (size_t index = 0; index < assets_.size (); ++index) {
		    const auto mount = std::string (prefix) + std::to_string (index) + "/";
		    if (!path.starts_with (mount)) {
			continue;
		    }
		    const auto relative = path.substr (mount.size ());
		    const auto& asset = assets_[index];
		    if (asset.file) {
			if (relative != asset.name) {
			    throw std::runtime_error ("unavailable property asset");
			}
			return new Resource (asset.file->duplicate (), relative);
		    }
		    if (!asset.root) {
			throw std::runtime_error ("unavailable property asset");
		    }
		    return new Resource (asset.root->open (relative), relative);
		}
		throw std::runtime_error ("unknown property asset");
	    }
	    if (fileScheme_) {
		throw std::runtime_error ("unavailable file URL");
	    }
	    return new Resource (root_->open (path), path);
	} catch (const std::exception&) {
	    return new Resource ();
	}
    }

private:
    std::shared_ptr<web_host::AssetRoot> root_;
    std::vector<PropertyAsset> assets_;
    bool fileScheme_;
    IMPLEMENT_REFCOUNTING (Factory);
};
class App final : public CefApp, public CefRenderProcessHandler {
public:
    explicit App (bool accelerated = false) :
	accelerated_ (accelerated || std::getenv ("WEB_HOST_ACCELERATED_PAINT")) { }
    CefRefPtr<CefRenderProcessHandler> GetRenderProcessHandler () override { return this; }
    void OnContextCreated (CefRefPtr<CefBrowser>, CefRefPtr<CefFrame> frame, CefRefPtr<CefV8Context> context) override {
	if (!frame->IsMain ()) {
	    return;
	}
	CefRefPtr<CefV8Value> result;
	CefRefPtr<CefV8Exception> exception;
	context->Eval (web_host::api, frame->GetURL (), 1, result, exception);
    }
    void OnRegisterCustomSchemes (CefRawPtr<CefSchemeRegistrar> registrar) override {
	registrar->AddCustomScheme (
	    "wp", CEF_SCHEME_OPTION_STANDARD | CEF_SCHEME_OPTION_SECURE | CEF_SCHEME_OPTION_FETCH_ENABLED
	);
    }
    void OnBeforeCommandLineProcessing (const CefString&, CefRefPtr<CefCommandLine> command) override {
	if (accelerated_) {
	    command->AppendSwitchWithValue ("ozone-platform", "wayland");
	    command->AppendSwitchWithValue ("use-gl", "angle");
	    command->AppendSwitchWithValue ("use-angle", "gl-egl");
	} else {
	    command->AppendSwitch ("disable-gpu");
	    command->AppendSwitch ("disable-software-rasterizer");
	    command->AppendSwitch ("disable-gpu-compositing");
	    command->AppendSwitchWithValue ("ozone-platform", "headless");
	}
	command->AppendSwitch ("no-sandbox");
	// Chromium 135 routes device output to a fake stream from process start.
	// The tab stays audible to CEF's loopback capturer.
	command->AppendSwitch ("disable-audio-output");
	command->AppendSwitchWithValue ("autoplay-policy", "no-user-gesture-required");
	command->AppendSwitch ("disable-background-networking");
    }

private:
    const bool accelerated_;
    IMPLEMENT_REFCOUNTING (App);
};
class Client final : public CefClient,
		     public CefAudioHandler,
		     public CefRenderHandler,
		     public CefLifeSpanHandler,
		     public CefLoadHandler,
		     public CefJSDialogHandler,
		     public CefDevToolsMessageObserver,
		     public CefPermissionHandler {
public:
    Client (
	web_host::ImagePool* images, web_host::DmaPaintSender* dma, Channel& channel,
	std::shared_ptr<web_host::Pcm> pcm, uint32_t width,
	uint32_t height, Json properties, int fps
    ) :
	images_ (images), dma_ (dma), channel_ (channel), pcm_ (std::move (pcm)), width_ (width), height_ (height),
	properties_ (std::move (properties)), fps_ (fps), wake_ (channel.wake ()) { }
    CefRefPtr<CefAudioHandler> GetAudioHandler () override { return this; }
    CefRefPtr<CefRenderHandler> GetRenderHandler () override { return this; }
    CefRefPtr<CefLifeSpanHandler> GetLifeSpanHandler () override { return this; }
    CefRefPtr<CefLoadHandler> GetLoadHandler () override { return this; }
    CefRefPtr<CefJSDialogHandler> GetJSDialogHandler () override { return this; }
    CefRefPtr<CefPermissionHandler> GetPermissionHandler () override { return this; }
    bool OnJSDialog (
	CefRefPtr<CefBrowser>, const CefString&, JSDialogType type, const CefString& message,
	const CefString&, CefRefPtr<CefJSDialogCallback>, bool& suppress
    ) override {
	// The off-screen browser cannot show a modal. Route the diagnostic
	// tagged by the bridge immediately after a failed WebGL context.
	suppress = true;
	constexpr std::u16string_view webgl = u"\x1f" u"lwe-webgl-startup:";
	if (type != JSDIALOGTYPE_ALERT || loaded_ || closing_ || startup_failed_ || message.length () < webgl.size ()
	    || !std::u16string_view (message.c_str (), message.length ()).starts_with (webgl)) {
	    return false;
	}
	constexpr size_t max_message = 512;
	auto detail = message.length () <= webgl.size () + max_message ? message.ToString ().substr (webgl.size ()) : "";
	if (detail.size () > max_message) {
	    detail.clear ();
	}
	std::replace_if (detail.begin (), detail.end (), [] (unsigned char ch) { return ch < 0x20 || ch == 0x7f; }, ' ');
	channel_.send ({
	    { "event", "error" },
	    { "message", detail.empty () ? "WebGL is unavailable in this Web renderer" : "WebGL startup: " + detail },
	});
	wake_->notify ();
	startup_failed_ = true;
	return false;
    }
    bool GetAudioParameters (CefRefPtr<CefBrowser>, CefAudioParameters& params) override {
	pcm_->traceParameters ();
	params.channel_layout = CEF_CHANNEL_LAYOUT_STEREO;
	params.sample_rate = web_host::Pcm::rate;
	params.frames_per_buffer = web_host::Pcm::frames;
	return true;
    }
    void OnAudioStreamStarted (CefRefPtr<CefBrowser>, const CefAudioParameters& params, int channels) override {
	pcm_->start (
	    params.channel_layout == CEF_CHANNEL_LAYOUT_STEREO ? channels : 0, params.sample_rate,
	    params.frames_per_buffer
	);
    }
    void OnAudioStreamPacket (CefRefPtr<CefBrowser>, const float** data, int frames, int64_t pts) override {
	pcm_->packet (data, frames, pts);
    }
    void OnAudioStreamStopped (CefRefPtr<CefBrowser>) override { pcm_->stop (); }
    void OnAudioStreamError (CefRefPtr<CefBrowser>, const CefString& message) override {
	pcm_->captureError (
	    message.empty () ? std::u16string_view () : std::u16string_view (message.c_str (), message.size ())
	);
    }
    bool OnShowPermissionPrompt (
	CefRefPtr<CefBrowser>, uint64_t, const CefString&, uint32_t, CefRefPtr<CefPermissionPromptCallback> callback
    ) override {
	callback->Continue (CEF_PERMISSION_RESULT_DENY);
	return true;
    }
    bool OnRequestMediaAccessPermission (
	CefRefPtr<CefBrowser>, CefRefPtr<CefFrame>, const CefString&, uint32_t,
	CefRefPtr<CefMediaAccessCallback> callback
    ) override {
	callback->Cancel ();
	return true;
    }
    void GetViewRect (CefRefPtr<CefBrowser>, CefRect& rect) override { rect = CefRect (0, 0, width_, height_); }
    void OnPaint (
	CefRefPtr<CefBrowser>, PaintElementType type, const RectList& dirtyRects, const void* buffer, int width, int height
    ) override {
	if (type != PET_VIEW || closing_ || startup_failed_ || !loaded_) {
	    return;
	}
	if (!images_) {
	    channel_.send ({ { "event", "error" }, { "message", "CEF returned software paint for DMA session" } });
	    close ();
	    return;
	}
	if (width != static_cast<int> (width_) || height != static_cast<int> (height_)) {
	    first_frame_ = false;
	    return;
	}
	// Paints suppressed during navigation or resize invalidate damage history.
	const auto damage = first_frame_ ? web_host::merge_damage (dirtyRects, width, height) : web_host::Damage {};
	repaint_pending_ = !images_->publish (buffer, width, height, generation_, damage);
        if (!repaint_pending_) {
            wake_->notify ();
        }
	if (!repaint_pending_ && !first_frame_) {
	    first_frame_ = true;
	    applyPause ();
	}
    }
    void OnAcceleratedPaint (
	CefRefPtr<CefBrowser>, PaintElementType type, const RectList&, const CefAcceleratedPaintInfo& info
    ) override {
	if (type != PET_VIEW || closing_ || startup_failed_ || !loaded_ || !dma_ || dma_->stopped ()) {
	    return;
	}
	if (info.extra.coded_size.width != static_cast<int> (width_)
	    || info.extra.coded_size.height != static_cast<int> (height_)) {
	    first_frame_ = false;
	    return;
	}
	const auto fourcc = info.format == CEF_COLOR_TYPE_BGRA_8888 ? 0x34325241u
	    : info.format == CEF_COLOR_TYPE_RGBA_8888 ? 0x34324241u : 0;
	if (info.plane_count != 1 || !fourcc || info.planes[0].offset > INT32_MAX
	    || info.planes[0].stride > INT32_MAX || info.planes[0].stride < width_ * 4
	    || info.planes[0].fd < 0) {
	    channel_.send ({ { "event", "error" }, { "message", "unsupported CEF DMA image" } });
	    close ();
	    return;
	}
	const auto& plane = info.planes[0];
	const web_host::DmaPaint paint {
	    generation_, info.modifier, width_, height_, fourcc,
	    static_cast<uint32_t> (plane.offset), plane.stride, 0
	};
	const bool published = dma_->publish (paint, plane.fd);
	repaint_pending_ = !published && !dma_->stopped ();
	if (published && !first_frame_) {
	    first_frame_ = true;
	    applyPause ();
	}
    }
    bool OnBeforePopup (
	CefRefPtr<CefBrowser>, CefRefPtr<CefFrame>, int, const CefString&, const CefString&, WindowOpenDisposition,
	bool, const CefPopupFeatures&, CefWindowInfo&, CefRefPtr<CefClient>&, CefBrowserSettings&,
	CefRefPtr<CefDictionaryValue>&, bool*
    ) override {
	return true;
    }
    void OnAfterCreated (CefRefPtr<CefBrowser> browser) override {
	browser_ = browser;
	devtools_ = browser_->GetHost ()->AddDevToolsMessageObserver (this);
    }
    void
    OnDevToolsMethodResult (CefRefPtr<CefBrowser>, int id, bool success, const void* result, size_t size) override {
	if (id != initialization_ || closing_ || startup_failed_) {
	    return;
	}
	initialization_ = 0;
	const auto* bytes = static_cast<const char*> (result);
	const auto value = Json::parse (bytes, bytes + size);
	if (!success || value.contains ("exceptionDetails")) {
	    channel_.send ({ { "event", "error" }, { "message", "Web initialization failed" } });
	    close ();
	    return;
	}
	if (!pending_properties_.empty ()) {
	    const auto changed = std::exchange (pending_properties_, Json::object ());
	    initializePage (changed, false);
	    return;
	}
	loaded_ = true;
	if (environment_.pending () && !pause_applied_) {
	    dispatchEnvironment (environment_.take_update ());
	}
	browser_->GetHost ()->Invalidate (PET_VIEW);
	channel_.send ({ { "event", "loaded" } });
    }
    void OnBeforeClose (CefRefPtr<CefBrowser>) override {
	if (stop_requested_) {
	    pcm_->beginClose ();
	}
	devtools_ = nullptr;
	browser_ = nullptr;
	closed_ = true;
    }
    void OnLoadStart (CefRefPtr<CefBrowser>, CefRefPtr<CefFrame> frame, TransitionType) override {
	if (frame->IsMain ()) {
	    loaded_ = false;
	    initialization_ = 0;
	    first_frame_ = false;
	    channel_.send ({ { "event", "loading" } });
	}
    }
    void OnLoadEnd (CefRefPtr<CefBrowser> browser, CefRefPtr<CefFrame> frame, int status) override {
	if (startup_failed_ || !frame->IsMain () || frame->GetURL ().ToString () == "about:blank") {
	    return;
	}
	if (status < 200 || status >= 300) {
	    channel_.send ({ { "event", "error" }, { "message", "entry load failed" } });
	    return;
	}
	pcm_->traceLoaded ();
	pending_properties_.clear ();
	initializePage (properties_, true);
    }
    void OnLoadError (
	CefRefPtr<CefBrowser>, CefRefPtr<CefFrame> frame, ErrorCode code, const CefString&, const CefString&
    ) override {
	if (frame->IsMain () && code != ERR_ABORTED) {
	    channel_.send ({ { "event", "error" }, { "message", "entry load error" } });
	}
    }
    void command (const Json& value) {
	const auto op = string (value, "op", 32);
	if (op == "stop") {
	    stop_requested_ = true;
	    close ();
	    return;
	}
	if (closing_) {
	    return;
	}
	if (op == "resize") {
	    auto width = integer (value, "width", INT32_MAX / 4), height = integer (value, "height", INT32_MAX),
		 generation = integer (value, "generation", UINT64_MAX);
	    if (!(images_ ? images_->fits (width, height) : dma_->fits (width, height))
		|| generation <= generation_) {
		throw std::runtime_error ("invalid resize");
	    }
	    width_ = width;
	    height_ = height;
	    generation_ = generation;
	    browser_->GetHost ()->WasResized ();
	    browser_->GetHost ()->Invalidate (PET_VIEW);
	} else if (op == "reload") {
	    if (pause_applied_) {
		lifecycle (false);
		pause_applied_ = false;
		browser_->GetHost ()->WasHidden (false);
	    }
	    browser_->Reload ();
	} else if (op == "pause") {
	    if (!value.contains ("paused") || !value["paused"].is_boolean ()) {
		throw std::runtime_error ("invalid pause state");
	    }
	    paused_ = value["paused"].get<bool> ();
	    browser_->GetHost ()->SetAudioMuted (paused_);
	    applyPause ();
	} else if (op == "properties") {
	    if (!value.contains ("properties") || !value["properties"].is_object ()) {
		throw std::runtime_error ("invalid properties");
	    }
	    properties_.update (value["properties"]);
	    if (loaded_ && !pause_applied_) {
		apply (value["properties"]);
	    } else {
		pending_properties_.update (value["properties"]);
	    }
	} else if (op == "environment") {
	    if (!value.contains ("environment")) {
		throw std::runtime_error ("invalid environment");
	    }
	    environment_.merge (value["environment"]);
	    if (loaded_ && !pause_applied_) {
		dispatchEnvironment (environment_.take_update ());
	    }
	} else if (op == "pointer") {
	    if (!value.contains ("x") || !value.contains ("y") || !value["x"].is_number_integer ()
		|| !value["y"].is_number_integer ()) {
		throw std::runtime_error ("invalid pointer");
	    }
	    auto x = value["x"].get<int64_t> (), y = value["y"].get<int64_t> ();
	    if (x < INT32_MIN || x > INT32_MAX || y < INT32_MIN || y > INT32_MAX) {
		throw std::runtime_error ("pointer range");
	    }
	    CefMouseEvent event;
	    event.x = std::clamp<int64_t> (x, 0, width_ - 1);
	    event.y = std::clamp<int64_t> (y, 0, height_ - 1);
	    event.modifiers = mouse_buttons_;
	    if (value.contains ("button") && !value["button"].is_null ()) {
		auto button = integer (value, "button", 2);
		if (!value.contains ("down") || !value["down"].is_boolean ()) {
		    throw std::runtime_error ("pointer down invalid");
		}
		const std::array<uint32_t, 3> flags { EVENTFLAG_LEFT_MOUSE_BUTTON, EVENTFLAG_MIDDLE_MOUSE_BUTTON,
						      EVENTFLAG_RIGHT_MOUSE_BUTTON };
		const bool down = value["down"].get<bool> ();
		mouse_buttons_ = down ? mouse_buttons_ | flags[button] : mouse_buttons_ & ~flags[button];
		event.modifiers = mouse_buttons_;
		browser_->GetHost ()->SendMouseClickEvent (
		    event, static_cast<cef_mouse_button_type_t> (button), !down, 1
		);
	    } else {
		browser_->GetHost ()->SendMouseMoveEvent (event, value.value ("leave", false));
	    }
	} else {
	    throw std::runtime_error ("unknown control operation");
	}
    }
    void tick () {
	if (pcm_->error ()) {
	    close ();
	}
	if (repaint_pending_ && !closing_ && (images_ ? images_->writable () : !dma_->stopped ())) {
	    repaint_pending_ = false;
	    browser_->GetHost ()->Invalidate (PET_VIEW);
	}
    }
    bool closed () const { return closed_; }

private:
    void lifecycle (bool paused) {
	auto params = CefDictionaryValue::Create ();
	params->SetString ("state", paused ? "frozen" : "active");
	if (!browser_->GetHost ()->ExecuteDevToolsMethod (0, "Page.setWebLifecycleState", params)) {
	    throw std::runtime_error ("cannot update Web lifecycle");
	}
    }
    void pauseCallback (bool paused) {
	auto params = CefDictionaryValue::Create ();
	params->SetString (
	    "expression",
	    std::string (
		"(()=>{if(location.protocol+'//'+location.host!=='wp://root')return;const "
		"p=window.wallpaperPropertyListener;if(typeof p?.setPaused==='function')p.setPaused("
	    ) + (paused ? "true" : "false")
		+ ");})();"
	);
	browser_->GetHost ()->ExecuteDevToolsMethod (0, "Runtime.evaluate", params);
    }
    void applyPause () {
	if (!loaded_ || !first_frame_ || paused_ == pause_applied_) {
	    return;
	}
	if (paused_) {
	    pauseCallback (true);
	}
	lifecycle (paused_);
	browser_->GetHost ()->WasHidden (paused_);
	pause_applied_ = paused_;
	if (!paused_) {
	    pauseCallback (false);
	    if (!pending_properties_.empty ()) {
		apply (pending_properties_);
		pending_properties_.clear ();
	    }
	    dispatchEnvironment (environment_.take_snapshot ());
	    browser_->GetHost ()->Invalidate (PET_VIEW);
	}
    }
    void close () {
	if (!closing_) {
	    if (pause_applied_) {
		lifecycle (false);
		pause_applied_ = false;
	    }
	    closing_ = true;
	    browser_->GetHost ()->CloseBrowser (true);
	}
    }
    void dispatchEnvironment (const std::string& literal) {
	browser_->GetMainFrame ()->ExecuteJavaScript (
	    "(()=>{if(location.protocol+'//'+location.host!=='wp://"
	    "root')return;window.__wallpaperEngineDispatch?.(JSON.parse("
		+ literal + "));})();",
	    browser_->GetMainFrame ()->GetURL (), 1
	);
    }
    void initializePage (const Json& values, bool initial) {
	const auto properties = Json (values.dump (-1, ' ', true)).dump (-1, ' ', true);
	const auto environment = environment_.take_snapshot ();
	std::string expression = "(()=>{if(location.protocol+'//'+location.host!=='wp://root')return;const "
				 "p=window.wallpaperPropertyListener;";
	if (initial) {
	    expression += "try{if(typeof p?.applyGeneralProperties==='function')p.applyGeneralProperties({fps:"
		+ std::to_string (fps_) + "});}catch(e){console.error(e)}";
	}
	expression += "try{if(typeof p?.applyUserProperties==='function')p.applyUserProperties(JSON.parse(" + properties
	    + "));}catch(e){console.error(e)}"
	      "window.__wallpaperEngineDispatch?.(JSON.parse("
	    + environment + "));return window.__wallpaperEngineReady();})()";
	auto params = CefDictionaryValue::Create ();
	params->SetString ("expression", expression);
	params->SetBool ("awaitPromise", true);
	initialization_ = browser_->GetHost ()->ExecuteDevToolsMethod (0, "Runtime.evaluate", params);
	if (!initialization_) {
	    throw std::runtime_error ("cannot initialize Web frame");
	}
    }
    void apply (const Json& properties) {
	const auto literal = Json (properties.dump (-1, ' ', true)).dump (-1, ' ', true);
	browser_->GetMainFrame ()->ExecuteJavaScript (
	    "(()=>{if(location.protocol+'//'+location.host!=='wp://root')return;const "
	    "p=window.wallpaperPropertyListener;if(typeof "
	    "p?.applyUserProperties==='function')p.applyUserProperties(JSON.parse("
		+ literal + "));})();",
	    browser_->GetMainFrame ()->GetURL (), 1
	);
    }
    web_host::ImagePool* images_;
    web_host::DmaPaintSender* dma_;
    Channel& channel_;
    const std::shared_ptr<web_host::Pcm> pcm_;
    uint32_t width_, height_;
    uint64_t generation_ = 1;
    Json properties_;
    web_host::Environment environment_;
    Json pending_properties_ = Json::object ();
    bool paused_ = false, pause_applied_ = false, first_frame_ = false;
    int fps_;
    const std::shared_ptr<web_host::WakeSignal> wake_;
    uint32_t mouse_buttons_ = 0;
    CefRefPtr<CefBrowser> browser_;
    CefRefPtr<CefRegistration> devtools_;
    int initialization_ = 0;
    bool startup_failed_ = false;
    bool loaded_ = false, closing_ = false, closed_ = false, repaint_pending_ = false, stop_requested_ = false;
    IMPLEMENT_REFCOUNTING (Client);
};
int worker (int argc, char** argv) {
    // CEF children must not keep the parent's control channel or image fd alive.
    fcntl (0, F_SETFD, FD_CLOEXEC);
    fcntl (3, F_SETFD, FD_CLOEXEC);
    Channel channel (0);
    std::optional<Json> init;
    while (!(init = channel.receive ())) {
	std::this_thread::sleep_for (std::chrono::milliseconds (1));
    }
    if (string (*init, "op") != "init" || integer (*init, "version", 3) != 3 || integer (*init, "generation", 1) != 1) {
	throw std::runtime_error ("invalid init version");
    }
    auto width = integer (*init, "width", INT32_MAX / 4), height = integer (*init, "height", INT32_MAX),
	 fps = integer (*init, "fps", 60);
    const bool accelerated = init->contains ("paint");
    if (accelerated && string (*init, "paint", 16) != "dmabuf") {
	throw std::runtime_error ("invalid paint transport");
    }
    std::unique_ptr<web_host::ImagePool> images;
    std::unique_ptr<web_host::DmaPaintSender> dma;
    if (accelerated) {
	dma = std::make_unique<web_host::DmaPaintSender> (3, integer (*init, "paint_capacity", INT64_MAX));
    } else {
	images = std::make_unique<web_host::ImagePool> (3);
    }
    if (!(images ? images->fits (width, height) : dma->fits (width, height))
	|| fps < 1 || !init->contains ("properties") || !(*init)["properties"].is_object ()) {
	throw std::runtime_error ("invalid init settings");
    }
    // Chromium's subprocesses execute App callbacks before a new init packet.
    // Publish only the transport selected and validated by this worker.
    if ((accelerated ? setenv ("WEB_HOST_ACCELERATED_PAINT", "1", 1)
		     : unsetenv ("WEB_HOST_ACCELERATED_PAINT")) < 0) {
	throw std::runtime_error ("cannot configure Web paint process mode");
    }
    const char* trace = std::getenv ("LWE_WEB_AUDIO_TRACE");
    auto pcm = std::make_shared<web_host::Pcm> (
	channel.pcmFd (), integer (*init, "pcm_session", UINT64_MAX), trace && std::string_view (trace) == "1", channel.wake ()
    );
    channel.closePcmFd ();
    auto root = std::make_shared<web_host::AssetRoot> (string (*init, "root"));
    std::vector<Factory::PropertyAsset> propertyAssets;
    if (init->contains ("property_assets")) {
	const auto& assets = (*init)["property_assets"];
	if (!assets.is_array ()) {
	    throw std::runtime_error ("invalid property assets");
	}
	for (const auto& asset : assets) {
	    if (!asset.is_object () || !asset.contains ("directory") || !asset["directory"].is_boolean ()) {
		throw std::runtime_error ("invalid property asset");
	    }
	    const fs::path rootPath = string (asset, "root");
	    const auto relative = string (asset, "relative");
	    if (!rootPath.is_absolute () || !valid_property_path (relative)) {
		throw std::runtime_error ("invalid property asset path");
	    }
	    try {
		if (asset["directory"].get<bool> ()) {
		    propertyAssets.push_back ({ std::make_shared<web_host::AssetRoot> (rootPath, relative), {}, {} });
		} else {
		    web_host::AssetRoot source (rootPath, web_host::AssetRoot::RootPolicy::NoSymlinks);
		    auto file = std::make_shared<web_host::AssetFile> (source.open (relative, true));
		    propertyAssets.push_back ({ {}, std::move (file), fs::path (relative).filename ().string () });
		}
	    } catch (const std::exception&) {
		propertyAssets.push_back ({ {}, {}, {} });
	    }
	}
    }
    auto entry = string (*init, "entry");
    if (entry.empty () || entry.front () == '/' || entry.find ("://") != std::string::npos) {
	throw std::runtime_error ("invalid entry");
    }
    const std::string url = "wp://root/" + entry;
    root->open (asset_path (url)); // fail missing entry before starting Chromium
    CefSettings settings;
    settings.no_sandbox = true;
    settings.windowless_rendering_enabled = true;
    CefString (&settings.resources_dir_path) = WEB_CEF_ROOT "/Resources";
    CefString (&settings.locales_dir_path) = WEB_CEF_ROOT "/Resources/locales";
    const char* profile = getenv ("WEB_HOST_PROFILE");
    if (!profile) {
	throw std::runtime_error ("missing supervised profile");
    }
    CefString (&settings.root_cache_path) = profile;
    CefString (&settings.log_file) = std::string (profile) + "/cef.log";
    if (!CefInitialize (CefMainArgs (argc, argv), settings, new App (accelerated), nullptr)) {
	throw std::runtime_error ("CEF initialize failed");
    }
    auto context = CefRequestContext::CreateContext (CefRequestContextSettings (), nullptr);
    if (!context->RegisterSchemeHandlerFactory ("wp", "root", new Factory (root, propertyAssets))) {
	throw std::runtime_error ("cannot register wallpaper scheme");
    }
    if (!propertyAssets.empty ()) {
	if (!context->RegisterSchemeHandlerFactory ("file", "", new Factory (root, propertyAssets, true))
	    || !CefAddCrossOriginWhitelistEntry ("wp://root", "file", "", false)) {
	    throw std::runtime_error ("cannot register property asset scheme");
	}
    }
    CefRefPtr<Client> client = new Client (images.get (), dma.get (), channel, pcm, width, height, (*init)["properties"], fps);
    CefWindowInfo window;
    window.SetAsWindowless (0);
    window.shared_texture_enabled = accelerated;
    CefBrowserSettings browser_settings;
    browser_settings.windowless_frame_rate = fps;
    browser_settings.javascript_access_clipboard = STATE_DISABLED;
    browser_settings.javascript_dom_paste = STATE_DISABLED;
    // Start the entry directly so an about:blank paint cannot outlive navigation.
    auto browser = CefBrowserHost::CreateBrowserSync (window, client, url, browser_settings, nullptr, context);
    if (!browser) {
	throw std::runtime_error ("CEF browser creation failed");
    }
    channel.send (
	{ { "event", "ready" }, { "version", 3 }, { "pcm_session", integer (*init, "pcm_session", UINT64_MAX) } }
    );
    while (!client->closed ()) {
	for (int i = 0; i < 8; ++i) {
	    auto command = channel.receive ();
	    if (!command) {
		break;
	    }
	    client->command (*command);
	}
	client->tick ();
	CefDoMessageLoopWork ();
	channel.flush ();
	std::this_thread::sleep_for (std::chrono::milliseconds (1));
    }
    browser = nullptr;
    client = nullptr;
    context = nullptr;
    CefShutdown ();
    pcm->dumpTrace (stderr);
    if (pcm->active () || pcm->error ()) {
	throw std::runtime_error ("PCM shutdown failed (error " + std::to_string (pcm->error ()) + ")");
    }
    return 0;
}
}
// CefExecuteProcess returns after Chromium replaces the zygote's stack guard.
// Its callers must not compare that new guard with a pre-fork stack canary.
NO_STACK_PROTECTOR int main (int argc, char** argv) {
    try {
	for (int i = 1; i < argc; ++i) {
	    if (std::string_view (argv[i]).starts_with ("--type=")) {
		return CefExecuteProcess (CefMainArgs (argc, argv), new App, nullptr);
	    }
	}
	if (argc == 2 && std::string_view (argv[1]) == "--namespace-init") {
	    return namespaceInit (argv[0]);
	}
	if (argc == 2 && std::string_view (argv[1]) == "--worker") {
	    return worker (argc, argv);
	}
	std::cerr << "web host requires inherited session descriptors\n";
	return 2;
    } catch (const std::exception& error) {
	std::cerr << "web host: " << error.what () << '\n';
	return 1;
    }
}
