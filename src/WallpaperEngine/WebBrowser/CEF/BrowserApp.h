#pragma once

#include "SubprocessApp.h"

namespace WallpaperEngine::WebBrowser::CEF {
/**
 * Provides custom protocol to contain everything under it
 */
class BrowserApp : public SubprocessApp, public CefBrowserProcessHandler {
public:
    [[nodiscard]] CefRefPtr<CefBrowserProcessHandler> GetBrowserProcessHandler () override;

    void OnBeforeCommandLineProcessing (const CefString& process_type, CefRefPtr<CefCommandLine> command_line) override;

private:
    IMPLEMENT_REFCOUNTING (BrowserApp);
};
} // namespace WallpaperEngine::WebBrowser::CEF
