#pragma once

#include "include/cef_request_context.h"
#include <memory>

namespace WallpaperEngine::Application {
class WallpaperApplication;
}

namespace WallpaperEngine::Assets {
class AssetLocator;
}

namespace WallpaperEngine::WebBrowser {
class WebBrowserContext {
public:
    explicit WebBrowserContext (WallpaperEngine::Application::WallpaperApplication& wallpaperApplication);
    ~WebBrowserContext ();

    static int executeSubprocess (int argc, char** argv);
    [[nodiscard]] CefRefPtr<CefRequestContext>
    createRequestContext (std::shared_ptr<const Assets::AssetLocator> assetLocator) const;

    WebBrowserContext (const WebBrowserContext&) = delete;
    WebBrowserContext& operator= (const WebBrowserContext&) = delete;
};
} // namespace WallpaperEngine::WebBrowser
