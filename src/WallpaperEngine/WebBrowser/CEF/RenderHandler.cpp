#include "RenderHandler.h"

#include "WallpaperEngine/Render/Wallpapers/CWeb.h"

using namespace WallpaperEngine::WebBrowser::CEF;

RenderHandler::RenderHandler (WallpaperEngine::Render::Wallpapers::CWeb* webdata) : m_webdata (webdata) { }

void RenderHandler::detach () { this->m_webdata = nullptr; }

void RenderHandler::setDocumentLoaded (bool loaded) {
    this->m_documentLoaded = loaded;
    this->resetPaintedFrame ();
}

void RenderHandler::resetPaintedFrame () {
    this->m_hasPaintedFrame = false;
    if (this->m_webdata) {
	this->m_webdata->m_renderedPaintedFrame = false;
    }
}

bool RenderHandler::hasPaintedFrame () const { return this->m_hasPaintedFrame; }

// Required by CEF
void RenderHandler::GetViewRect (CefRefPtr<CefBrowser> browser, CefRect& rect) {
    rect = this->m_webdata ? CefRect (0, 0, this->m_webdata->getWidth (), this->m_webdata->getHeight ())
			   : CefRect (0, 0, 1, 1);
}

// Will be executed in CEF message loop
void RenderHandler::OnPaint (
    CefRefPtr<CefBrowser> browser, PaintElementType type, const RectList& dirtyRects, const void* buffer,
    const int width, const int height
) {
    if (!this->m_webdata || type != PET_VIEW) {
	return;
    }

    glActiveTexture (GL_TEXTURE0);
    glBindTexture (GL_TEXTURE_2D, this->m_webdata->getWallpaperTexture ());
    glTexImage2D (GL_TEXTURE_2D, 0, GL_RGBA, width, height, 0, GL_BGRA_EXT, GL_UNSIGNED_BYTE, buffer);
    glBindTexture (GL_TEXTURE_2D, 0);
    this->m_hasPaintedFrame = this->m_documentLoaded;
}
