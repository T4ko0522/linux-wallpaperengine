#pragma once

#include "include/cef_app.h"

namespace WallpaperEngine::WebBrowser::CEF {
class SubprocessApp : public CefApp {
public:
    void OnRegisterCustomSchemes (CefRawPtr<CefSchemeRegistrar> registrar) override;

private:
    IMPLEMENT_REFCOUNTING (SubprocessApp);
};
}
