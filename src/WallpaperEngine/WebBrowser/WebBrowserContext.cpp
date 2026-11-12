#include "WebBrowserContext.h"
#include "CEF/BrowserApp.h"
#include "CEF/WPSchemeHandlerFactory.h"
#include "WallpaperEngine/Application/WallpaperApplication.h"
#include "WallpaperEngine/Logging/Log.h"
#include "include/cef_app.h"
#include <csignal>
#include <filesystem>
#include <random>
#include <sstream>

using namespace WallpaperEngine::WebBrowser;

#if defined(OS_POSIX)
namespace {
class ApplicationSignalHandlers {
public:
    ApplicationSignalHandlers () {
	sigaction (SIGINT, nullptr, &this->m_interrupt);
	sigaction (SIGTERM, nullptr, &this->m_terminate);
    }

    ~ApplicationSignalHandlers () {
	sigaction (SIGINT, &this->m_interrupt, nullptr);
	sigaction (SIGTERM, &this->m_terminate, nullptr);
    }

private:
    struct sigaction m_interrupt {};
    struct sigaction m_terminate {};
};
}
#endif

// TODO: THIS IS USED TO GENERATE A RANDOM FOLDER FOR THE CHROME PROFILE, MAYBE A DIFFERENT APPROACH WOULD BE BETTER?
namespace uuid {
static std::random_device rd;
static std::mt19937 gen (rd ());
static std::uniform_int_distribution<> dis (0, 15);
static std::uniform_int_distribution<> dis2 (8, 11);

std::string generate_uuid_v4 () {
    std::stringstream ss;
    int i;
    ss << std::hex;
    for (i = 0; i < 8; i++) {
	ss << dis (gen);
    }
    ss << "-";
    for (i = 0; i < 4; i++) {
	ss << dis (gen);
    }
    ss << "-4";
    for (i = 0; i < 3; i++) {
	ss << dis (gen);
    }
    ss << "-";
    ss << dis2 (gen);
    for (i = 0; i < 3; i++) {
	ss << dis (gen);
    }
    ss << "-";
    for (i = 0; i < 12; i++) {
	ss << dis (gen);
    };
    return ss.str ();
}
}

int WebBrowserContext::executeSubprocess (int argc, char** argv) {
    return CefExecuteProcess (CefMainArgs (argc, argv), new CEF::SubprocessApp, nullptr);
}

WebBrowserContext::WebBrowserContext (WallpaperEngine::Application::WallpaperApplication& wallpaperApplication) {
    const auto& context = wallpaperApplication.getContext ();
    const CefMainArgs main_args (context.getArgc (), context.getArgv ());
    CefSettings settings;
    std::string cache_path = (std::filesystem::temp_directory_path () / uuid::generate_uuid_v4 ()).string ();
    // CefString(&settings.locales_dir_path) = "OffScreenCEF/godot/locales";
    // CefString(&settings.resources_dir_path) = "OffScreenCEF/godot/";
    // CefString(&settings.framework_dir_path) = "OffScreenCEF/godot/";
    // CefString(&settings.cache_path) = "OffScreenCEF/godot/";
    //  CefString(&settings.browser_subprocess_path) = "path/to/client"
    cef_string_utf8_to_utf16 (cache_path.c_str (), cache_path.length (), &settings.root_cache_path);
    settings.windowless_rendering_enabled = true;
#if defined(CEF_NO_SANDBOX)
    settings.no_sandbox = true;
#endif

#if defined(OS_POSIX)
    // Chromium installs its shutdown handlers even when CEF signal handlers are disabled.
    const ApplicationSignalHandlers signalHandlers;
#endif
    if (!CefInitialize (main_args, settings, new CEF::BrowserApp, nullptr)) {
	sLog.exception ("CefInitialize: failed");
    }
}

CefRefPtr<CefRequestContext>
WebBrowserContext::createRequestContext (std::shared_ptr<const Assets::AssetLocator> assetLocator) const {
    using CEF::WPSchemeHandlerFactory;
    auto context = CefRequestContext::CreateContext (CefRequestContextSettings (), nullptr);
    if (!context
	|| !context->RegisterSchemeHandlerFactory (
	    WPSchemeHandlerFactory::Scheme, WPSchemeHandlerFactory::Domain,
	    new WPSchemeHandlerFactory (std::move (assetLocator))
	)) {
	sLog.exception ("Could not register the web wallpaper asset handler");
    }
    return context;
}

WebBrowserContext::~WebBrowserContext () {
    sLog.out ("Shutting down CEF");
    CefShutdown ();
}
