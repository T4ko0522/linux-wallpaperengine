#include "BrowserClient.h"

#include "include/wrapper/cef_helpers.h"

using namespace WallpaperEngine::WebBrowser::CEF;

BrowserClient::BrowserClient (CefRefPtr<RenderHandler> renderHandler) : m_renderHandler (std::move (renderHandler)) { }

CefRefPtr<CefRenderHandler> BrowserClient::GetRenderHandler () { return m_renderHandler; }

CefRefPtr<CefLoadHandler> BrowserClient::GetLoadHandler () { return this; }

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

    const auto address = frame->GetURL ().ToString ();
    if (address.empty () || address.starts_with ("about:blank")) {
	return;
    }

    // Request a new paint even for static documents that painted before the load completed.
    this->m_renderHandler->setDocumentLoaded (true);
    browser->GetHost ()->Invalidate (PET_VIEW);
}
