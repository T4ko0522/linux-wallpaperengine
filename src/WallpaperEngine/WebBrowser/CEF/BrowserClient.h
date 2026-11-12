#pragma once

#include "RenderHandler.h"
#include "include/cef_client.h"

#include <nlohmann/json_fwd.hpp>
#include <string>

namespace WallpaperEngine::WebBrowser::CEF {
// *************************************************************************
//! \brief Provide access to browser-instance-specific callbacks. A single
//! CefClient instance can be shared among any number of browsers.
// *************************************************************************
class BrowserClient : public CefClient, public CefLifeSpanHandler, public CefLoadHandler {
public:
    BrowserClient (CefRefPtr<RenderHandler> renderHandler, const nlohmann::json& userProperties);

    [[nodiscard]] CefRefPtr<CefRenderHandler> GetRenderHandler () override;
    [[nodiscard]] CefRefPtr<CefLifeSpanHandler> GetLifeSpanHandler () override;
    [[nodiscard]] CefRefPtr<CefLoadHandler> GetLoadHandler () override;
    bool OnBeforePopup (
	CefRefPtr<CefBrowser> browser, CefRefPtr<CefFrame> frame, int popupId, const CefString& targetUrl,
	const CefString& targetFrameName, WindowOpenDisposition targetDisposition, bool userGesture,
	const CefPopupFeatures& popupFeatures, CefWindowInfo& windowInfo, CefRefPtr<CefClient>& client,
	CefBrowserSettings& settings, CefRefPtr<CefDictionaryValue>& extraInfo, bool* noJavascriptAccess
    ) override;
    void OnAfterCreated (CefRefPtr<CefBrowser> browser) override;
    void OnBeforeClose (CefRefPtr<CefBrowser> browser) override;
    void OnLoadStart (CefRefPtr<CefBrowser> browser, CefRefPtr<CefFrame> frame, TransitionType transitionType) override;
    void OnLoadEnd (CefRefPtr<CefBrowser> browser, CefRefPtr<CefFrame> frame, int httpStatusCode) override;

    [[nodiscard]] CefBrowser* getBrowser () const;
    void close ();

private:
    CefRefPtr<RenderHandler> m_renderHandler = nullptr;
    const std::string m_applyUserProperties;
    CefRefPtr<CefBrowser> m_browser = nullptr;

    IMPLEMENT_REFCOUNTING (BrowserClient);
};
} // namespace WallpaperEngine::WebBrowser::CEF
