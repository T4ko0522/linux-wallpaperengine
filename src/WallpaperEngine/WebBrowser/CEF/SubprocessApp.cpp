#include "SubprocessApp.h"
#include "WPSchemeHandlerFactory.h"

using namespace WallpaperEngine::WebBrowser::CEF;

void SubprocessApp::OnRegisterCustomSchemes (CefRawPtr<CefSchemeRegistrar> registrar) {
    registrar->AddCustomScheme (
	WPSchemeHandlerFactory::Scheme,
	CEF_SCHEME_OPTION_STANDARD | CEF_SCHEME_OPTION_SECURE | CEF_SCHEME_OPTION_FETCH_ENABLED
    );
}
