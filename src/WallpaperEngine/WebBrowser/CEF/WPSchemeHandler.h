#pragma once

#include <optional>
#include <string>

#include "WallpaperEngine/Assets/AssetLocator.h"

#include "include/cef_resource_handler.h"
#include "include/wrapper/cef_helpers.h"

namespace WallpaperEngine::WebBrowser::CEF {

using namespace WallpaperEngine::Assets;

/**
 * Serves wallpaper files from the browser's project.
 */
class WPSchemeHandler : public CefResourceHandler {
public:
    explicit WPSchemeHandler (std::shared_ptr<const AssetLocator> assetLocator);

    [[nodiscard]] static std::optional<std::string> assetPath (const CefString& url);

    bool Open (CefRefPtr<CefRequest> request, bool& handle_request, CefRefPtr<CefCallback> callback) override;

    void
    GetResponseHeaders (CefRefPtr<CefResponse> response, int64_t& response_length, CefString& redirectUrl) override;

    void Cancel () override;

    bool
    Read (void* data_out, int bytes_to_read, int& bytes_read, CefRefPtr<CefResourceReadCallback> callback) override;

private:
    std::shared_ptr<const AssetLocator> m_assetLocator;
    ReadStreamSharedPtr m_contents = nullptr;
    std::string m_mimeType;

    IMPLEMENT_REFCOUNTING (WPSchemeHandler);
    DISALLOW_COPY_AND_ASSIGN (WPSchemeHandler);
};
};
