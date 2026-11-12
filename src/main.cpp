#include <csignal>
#include <iostream>

#include "WallpaperEngine/Application/ApplicationContext.h"
#include "WallpaperEngine/Application/WallpaperApplication.h"
#include "WallpaperEngine/Logging/Log.h"
#include "WallpaperEngine/WebBrowser/WebBrowserContext.h"
#include <memory>

WallpaperEngine::Application::WallpaperApplication* app;

void signalhandler (const int sig) {
    if (app == nullptr) {
	return;
    }

    app->signal (sig);
}

void initLogging () {
    sLog.addOutput (new std::ostream (std::cout.rdbuf ()));
    sLog.addError (new std::ostream (std::cerr.rdbuf ()));
}

int main (int argc, char* argv[]) {
    std::unique_ptr<WallpaperEngine::Application::ApplicationContext> context;
    std::unique_ptr<WallpaperEngine::Application::WallpaperApplication> application;
    try {
	if (const int result = WallpaperEngine::WebBrowser::WebBrowserContext::executeSubprocess (argc, argv);
	    result >= 0) {
	    return result;
	}
	initLogging ();

	context = std::make_unique<WallpaperEngine::Application::ApplicationContext> (argc, argv);
	auto& appContext = *context;

	appContext.loadSettingsFromArgv ();

	application = std::make_unique<WallpaperEngine::Application::WallpaperApplication> (appContext);
	app = application.get ();

	// halt if the list-properties option was specified
	if (appContext.settings.general.onlyListProperties) {
	    app = nullptr;
	    return 0;
	}

	// attach signals to gracefully stop
	std::signal (SIGINT, signalhandler);
	std::signal (SIGTERM, signalhandler);
	std::signal (SIGKILL, signalhandler);

	// show the wallpaper application
	app->show ();

	// remove signal handlers before destroying app
	std::signal (SIGINT, SIG_DFL);
	std::signal (SIGTERM, SIG_DFL);
	std::signal (SIGKILL, SIG_DFL);

	app = nullptr;

	return 0;
    } catch (const std::exception& e) {
	std::signal (SIGINT, SIG_DFL);
	std::signal (SIGTERM, SIG_DFL);
	app = nullptr;
	std::cerr << e.what () << std::endl;
	return 1;
    }
}