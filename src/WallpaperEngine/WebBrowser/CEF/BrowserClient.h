#pragma once

#include "RenderHandler.h"
#include "include/cef_client.h"

namespace WallpaperEngine::WebBrowser::CEF {
// *************************************************************************
//! \brief Provide access to browser-instance-specific callbacks. A single
//! CefClient instance can be shared among any number of browsers.
// *************************************************************************
class BrowserClient : public CefClient, public CefLoadHandler {
public:
    explicit BrowserClient (CefRefPtr<RenderHandler> renderHandler);

    [[nodiscard]] CefRefPtr<CefRenderHandler> GetRenderHandler () override;

    [[nodiscard]] CefRefPtr<CefLoadHandler> GetLoadHandler () override;
    void OnLoadStart (CefRefPtr<CefBrowser> browser, CefRefPtr<CefFrame> frame, TransitionType transitionType) override;
    void OnLoadEnd (CefRefPtr<CefBrowser> browser, CefRefPtr<CefFrame> frame, int httpStatusCode) override;

    CefRefPtr<RenderHandler> m_renderHandler = nullptr;

    IMPLEMENT_REFCOUNTING (BrowserClient);
};
} // namespace WallpaperEngine::WebBrowser::CEF
