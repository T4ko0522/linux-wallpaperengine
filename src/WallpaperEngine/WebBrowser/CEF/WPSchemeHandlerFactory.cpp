#include "WPSchemeHandlerFactory.h"
#include "WPSchemeHandler.h"
#include "include/wrapper/cef_helpers.h"

using namespace WallpaperEngine::WebBrowser::CEF;

WPSchemeHandlerFactory::WPSchemeHandlerFactory (std::shared_ptr<const Assets::AssetLocator> assetLocator) :
    m_assetLocator (std::move (assetLocator)) { }

CefRefPtr<CefResourceHandler> WPSchemeHandlerFactory::Create (
    CefRefPtr<CefBrowser> browser, CefRefPtr<CefFrame> frame, const CefString& scheme_name,
    CefRefPtr<CefRequest> request
) {
    CEF_REQUIRE_IO_THREAD ();
    return new WPSchemeHandler (this->m_assetLocator);
}
