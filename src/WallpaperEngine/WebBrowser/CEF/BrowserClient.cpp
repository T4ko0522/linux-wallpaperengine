#include "BrowserClient.h"
#include "WPSchemeHandlerFactory.h"

#include "include/cef_app.h"
#include "include/wrapper/cef_helpers.h"

#include <chrono>
#include <format>
#include <nlohmann/json.hpp>
#include <thread>

using namespace WallpaperEngine::WebBrowser::CEF;

namespace {
const std::string wallpaperOrigin
    = std::string (WPSchemeHandlerFactory::Scheme) + "://" + WPSchemeHandlerFactory::Domain;

std::string applyUserPropertiesScript (const nlohmann::json& userProperties) {
    // Encode the payload as a JavaScript string literal and parse it as JSON in the page.
    const auto payload = userProperties.dump (-1, ' ', true, nlohmann::json::error_handler_t::replace);
    return std::format (
	R"JS((() => {{
    if (window.location.protocol + '//' + window.location.host !== {}) return;
    const listener = window.wallpaperPropertyListener;
    if (typeof listener?.applyUserProperties === 'function') {{
        listener.applyUserProperties(JSON.parse({}));
    }}
}})();)JS",
	nlohmann::json (wallpaperOrigin).dump (), nlohmann::json (payload).dump ()
    );
}
}

BrowserClient::BrowserClient (CefRefPtr<RenderHandler> renderHandler, const nlohmann::json& userProperties) :
    m_renderHandler (std::move (renderHandler)), m_applyUserProperties (applyUserPropertiesScript (userProperties)) { }

CefRefPtr<CefRenderHandler> BrowserClient::GetRenderHandler () { return m_renderHandler; }

CefRefPtr<CefLifeSpanHandler> BrowserClient::GetLifeSpanHandler () { return this; }

CefRefPtr<CefLoadHandler> BrowserClient::GetLoadHandler () { return this; }

bool BrowserClient::OnBeforePopup (
    CefRefPtr<CefBrowser>, CefRefPtr<CefFrame>, int, const CefString&, const CefString&, WindowOpenDisposition, bool,
    const CefPopupFeatures&, CefWindowInfo&, CefRefPtr<CefClient>&, CefBrowserSettings&, CefRefPtr<CefDictionaryValue>&,
    bool*
) {
    // A wallpaper has one off-screen view.
    return true;
}

void BrowserClient::OnAfterCreated (CefRefPtr<CefBrowser> browser) {
    CEF_REQUIRE_UI_THREAD ();
    this->m_browser = std::move (browser);
}

void BrowserClient::OnBeforeClose (CefRefPtr<CefBrowser> browser) {
    CEF_REQUIRE_UI_THREAD ();
    if (this->m_browser && browser->IsSame (this->m_browser)) {
	this->m_browser = nullptr;
    }
}

void BrowserClient::OnLoadStart (CefRefPtr<CefBrowser>, CefRefPtr<CefFrame> frame, TransitionType) {
    CEF_REQUIRE_UI_THREAD ();
    if (frame->IsMain ()) {
	this->m_renderHandler->setDocumentLoaded (false);
    }
}

void BrowserClient::OnLoadEnd (CefRefPtr<CefBrowser> browser, CefRefPtr<CefFrame> frame, int httpStatusCode) {
    CEF_REQUIRE_UI_THREAD ();
    if (!frame->IsMain () || httpStatusCode < 200 || httpStatusCode >= 300) {
	return;
    }

    const auto url = frame->GetURL ();
    const auto address = url.ToString ();
    if (address.empty () || address.starts_with ("about:blank")) {
	return;
    }
    if (address.starts_with (wallpaperOrigin + "/")) {
	frame->ExecuteJavaScript (this->m_applyUserProperties, url, 1);
    }

    // Request a new paint even for static documents that painted before the load completed.
    this->m_renderHandler->setDocumentLoaded (true);
    browser->GetHost ()->Invalidate (PET_VIEW);
}

CefBrowser* BrowserClient::getBrowser () const { return this->m_browser.get (); }

void BrowserClient::close () {
    CEF_REQUIRE_UI_THREAD ();
    if (!this->m_browser) {
	return;
    }

    this->m_browser->GetHost ()->CloseBrowser (true);
    while (this->m_browser) {
	CefDoMessageLoopWork ();
	if (this->m_browser) {
	    std::this_thread::sleep_for (std::chrono::milliseconds (1));
	}
    }
}
