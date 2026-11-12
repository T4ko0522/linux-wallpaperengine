#pragma once

#include "WallpaperEngine/Assets/AssetLocator.h"
#include "include/cef_scheme.h"

namespace WallpaperEngine::WebBrowser::CEF {
/**
 * Simple factory that creates a scheme handler for wp when requested by Cef
 */
class WPSchemeHandlerFactory : public CefSchemeHandlerFactory {
public:
    static constexpr auto Scheme = "wp";
    static constexpr auto Domain = "root";

    explicit WPSchemeHandlerFactory (std::shared_ptr<const Assets::AssetLocator> assetLocator);

    CefRefPtr<CefResourceHandler> Create (
	CefRefPtr<CefBrowser> browser, CefRefPtr<CefFrame> frame, const CefString& scheme_name,
	CefRefPtr<CefRequest> request
    ) override;

private:
    std::shared_ptr<const Assets::AssetLocator> m_assetLocator;

    IMPLEMENT_REFCOUNTING (WPSchemeHandlerFactory);
    DISALLOW_COPY_AND_ASSIGN (WPSchemeHandlerFactory);
};
} // namespace WallpaperEngine::WebBrowser::CEF
