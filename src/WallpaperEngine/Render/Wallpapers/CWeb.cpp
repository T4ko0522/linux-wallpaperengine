// This code is a modification of the original projects that can be found at
// https://github.com/if1live/cef-gl-example
// https://github.com/andmcgregor/cefgui
#include "CWeb.h"
#include "WallpaperEngine/WebBrowser/CEF/WPSchemeHandler.h"
#include "WallpaperEngine/WebBrowser/CEF/WPSchemeHandlerFactory.h"
#include "WallpaperEngine/WebBrowser/WebBrowserContext.h"
#include "include/cef_app.h"

#include "WallpaperEngine/Data/Model/Project.h"
#include "WallpaperEngine/Data/Model/Property.h"
#include "WallpaperEngine/Data/Model/Wallpaper.h"
#include "WallpaperEngine/Logging/Log.h"

#include <algorithm>
#include <format>
#include <nlohmann/json.hpp>

using namespace WallpaperEngine::Render;
using namespace WallpaperEngine::Render::Wallpapers;

using namespace WallpaperEngine::WebBrowser;
using namespace WallpaperEngine::WebBrowser::CEF;

namespace {
nlohmann::json propertyValue (const Property& property) {
    switch (property.getType ()) {
	case DynamicValue::Boolean:
	    return property.getBool ();
	case DynamicValue::Float:
	    return property.getFloat ();
	case DynamicValue::Int:
	    return property.getInt ();
	case DynamicValue::String:
	    return property.getString ();
	case DynamicValue::Vec4:
	    {
		const auto& color = property.getVec3 ();
		return std::format ("{} {} {}", color.r, color.g, color.b);
	    }
	default:
	    return nullptr;
    }
}

nlohmann::json initialUserProperties (const Properties& properties) {
    auto result = nlohmann::json::object ();
    for (const auto& [name, property] : properties) {
	if (const auto* combo = dynamic_cast<const PropertyCombo*> (property.get ())) {
	    if (const auto* option = combo->getSelectedOption ()) {
		result[name] = {
		    { "value",
		      std::visit ([] (const auto& value) { return nlohmann::json (value); }, option->selection.value) },
		    { "text", option->label },
		};
	    }
	    continue;
	}

	auto value = propertyValue (*property);
	if (value.is_null () || property->is<PropertyText> ()) {
	    continue;
	}

	result[name] = { { "value", std::move (value) } };
    }
    return result;
}
}

CWeb::CWeb (
    const Wallpaper& wallpaper, RenderContext& context, AudioContext& audioContext, WebBrowserContext& browserContext,
    const WallpaperState::TextureUVsScaling& scalingMode, const uint32_t& clampMode
) : CWallpaper (wallpaper, context, audioContext, scalingMode, clampMode) {
    const auto& web = this->getWeb ();
    const std::string htmlURL
	= std::string (WPSchemeHandlerFactory::Scheme) + "://" + WPSchemeHandlerFactory::Domain + "/" + web.filename;
    const auto entryPath = WPSchemeHandler::assetPath (htmlURL);
    if (!entryPath) {
	sLog.exception ("Invalid web wallpaper entry point ", web.filename);
    }
    try {
	(void)web.project.assetLocator->read (*entryPath);
    } catch (const std::runtime_error& error) {
	sLog.exception ("Could not read web wallpaper entry point ", web.filename, ": ", error.what ());
    }

    // setup framebuffers
    this->setupFramebuffers ();

    CefWindowInfo window_info;
    window_info.SetAsWindowless (0);

    this->m_renderHandler = new WebBrowser::CEF::RenderHandler (this);

    CefBrowserSettings browserSettings;
    // CEF accepts windowless frame rate limits between 1 and 60 FPS.
    const int maximumFPS = context.getApp ().getContext ().settings.render.maximumFPS;
    browserSettings.windowless_frame_rate = std::clamp (maximumFPS, 1, 60);

    this->m_client
	= new WebBrowser::CEF::BrowserClient (m_renderHandler, initialUserProperties (web.project.properties));
    const auto requestContext = browserContext.createRequestContext (web.project.assetLocator);
    const auto browser = CefBrowserHost::CreateBrowserSync (
	window_info, this->m_client, htmlURL, browserSettings, nullptr, requestContext
    );
    if (!browser) {
	sLog.exception ("Could not create the web wallpaper browser");
    }
    sLog.out ("Web wallpaper frame rate limit: ", browser->GetHost ()->GetWindowlessFrameRate (), " FPS");
}

void CWeb::setSize (const int width, const int height) {
    this->m_width = width > 0 ? width : this->m_width;
    this->m_height = height > 0 ? height : this->m_height;

    // do not refresh the texture if any of the sizes are invalid
    if (this->m_width <= 0 || this->m_height <= 0) {
	return;
    }

    // reconfigure the texture
    glBindTexture (GL_TEXTURE_2D, this->getWallpaperTexture ());
    glTexImage2D (
	GL_TEXTURE_2D, 0, GL_RGBA8, this->getWidth (), this->getHeight (), 0, GL_RGBA, GL_UNSIGNED_BYTE, nullptr
    );
    this->m_renderHandler->resetPaintedFrame ();

    // Notify cef that it was resized(maybe it's not even needed)
    if (auto* browser = this->m_client->getBrowser ()) {
	browser->GetHost ()->WasResized ();
    }
}

void CWeb::renderFrame (const glm::ivec4& viewport) {
    // ensure the viewport matches the window size, and resize if needed
    if (viewport.z != this->getWidth () || viewport.w != this->getHeight ()) {
	this->setSize (viewport.z, viewport.w);
    }

    // ensure the virtual mouse position is up to date
    this->updateMouse (viewport);
    // use the scene's framebuffer by default
    glBindFramebuffer (GL_FRAMEBUFFER, this->getWallpaperFramebuffer ());
    // ensure we render over the whole framebuffer
    glViewport (0, 0, this->getWidth (), this->getHeight ());

    // Cef processes all messages, including OnPaint, which renders frame
    // If there is no OnPaint in message loop, we will not update(render) frame
    //  This means some frames will not have OnPaint call in cef messageLoop
    //  Because of that glClear will result in flickering on higher fps
    //  Do not use glClear until some method to control rendering with cef is supported
    // We might actually try to use cef to execute javascript, and not using off-screen rendering at all
    // But for now let it be like this
    //  glClear (GL_COLOR_BUFFER_BIT | GL_DEPTH_BUFFER_BIT);
    CefDoMessageLoopWork ();
    // A CEF tick can paint other wallpapers too. Wait for this wallpaper's own render pass before capture.
    this->m_renderedPaintedFrame = this->m_renderHandler->hasPaintedFrame ();
}

bool CWeb::isScreenshotReady () const { return this->m_renderedPaintedFrame; }

void CWeb::updateMouse (const glm::ivec4& viewport) {
    auto* browser = this->m_client->getBrowser ();
    if (!browser) {
	return;
    }
    auto host = browser->GetHost ();

    // update virtual mouse position first
    auto& input = this->getContext ().getInputContext ().getMouseInput ();

    const glm::dvec2 position = input.position ();
    const auto leftClick = input.leftClick ();
    const auto rightClick = input.rightClick ();

    CefMouseEvent evt;
    // Set mouse current position. Maybe clamps are not needed
    evt.x = std::clamp (static_cast<int> (position.x - viewport.x), 0, viewport.z);
    // Convert from OpenGL coordinates (Y=0 at bottom) to CEF coordinates (Y=0 at top)
    evt.y = viewport.w - std::clamp (static_cast<int> (position.y - viewport.y), 0, viewport.w);
    // Send mouse position to cef
    host->SendMouseMoveEvent (evt, false);

    // TODO: ANY OTHER MOUSE EVENTS TO SEND?
    if (leftClick != this->m_leftClick) {
	host->SendMouseClickEvent (
	    evt, CefBrowserHost::MouseButtonType::MBT_LEFT,
	    leftClick == WallpaperEngine::Input::MouseClickStatus::Released, 1
	);
    }

    if (rightClick != this->m_rightClick) {
	host->SendMouseClickEvent (
	    evt, CefBrowserHost::MouseButtonType::MBT_RIGHT,
	    rightClick == WallpaperEngine::Input::MouseClickStatus::Released, 1
	);
    }

    this->m_leftClick = leftClick;
    this->m_rightClick = rightClick;
}

CWeb::~CWeb () {
    this->m_renderHandler->detach ();
    this->m_client->close ();
}
