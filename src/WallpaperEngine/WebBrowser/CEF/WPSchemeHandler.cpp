#include "WPSchemeHandler.h"
#include <iostream>

#include "MimeTypes.h"
#include "include/cef_parser.h"

using namespace WallpaperEngine::WebBrowser::CEF;

WPSchemeHandler::WPSchemeHandler (std::shared_ptr<const AssetLocator> assetLocator) :
    m_assetLocator (std::move (assetLocator)) { }

std::optional<std::string> WPSchemeHandler::assetPath (const CefString& url) {
    CefURLParts parts;
    if (!CefParseURL (url, parts)) {
	return std::nullopt;
    }
    const std::string path = CefString (&parts.path);
    if (path.size () <= 1) {
	return std::nullopt;
    }
    return path.substr (1);
}

bool WPSchemeHandler::Open (CefRefPtr<CefRequest> request, bool& handle_request, CefRefPtr<CefCallback> callback) {
    DCHECK (!CefCurrentlyOn (TID_UI) && !CefCurrentlyOn (TID_IO));

#if !NDEBUG
    std::cout << "Processing request for path " << request->GetURL ().c_str () << std::endl;
#endif
    handle_request = true;
    const auto file = assetPath (request->GetURL ());
    if (!file) {
	return true;
    }

    try {
	const char* mime = MimeTypes::getType (file->c_str ());
	this->m_mimeType = mime ? mime : "application/octet-stream";
	this->m_contents = this->m_assetLocator->read (*file);
    } catch (const std::runtime_error&) {
#if !NDEBUG
	std::cout << "Cannot read file " << *file << std::endl;
#endif
    }

    return true;
}

void WPSchemeHandler::GetResponseHeaders (
    CefRefPtr<CefResponse> response, int64_t& response_length, CefString& redirectUrl
) {
    CEF_REQUIRE_IO_THREAD ();

    if (!this->m_contents) {
	response->SetError (ERR_FILE_NOT_FOUND);
	response->SetStatus (404);
	response_length = 0;
	return;
    }

    response->SetMimeType (this->m_mimeType);
    response->SetStatus (200);

    // signals an unknown-length file
    response_length = -1;
}

void WPSchemeHandler::Cancel () { CEF_REQUIRE_IO_THREAD (); }

bool WPSchemeHandler::Read (
    void* data_out, int bytes_to_read, int& bytes_read, CefRefPtr<CefResourceReadCallback> callback
) {
    DCHECK (!CefCurrentlyOn (TID_UI) && !CefCurrentlyOn (TID_IO));

    bytes_read = 0;

    if (!this->m_contents || this->m_contents->eof ()) {
	return false;
    }

    try {
	this->m_contents->read (static_cast<std::istream::char_type*> (data_out), bytes_to_read);
    } catch (const std::ios::failure&) {
	bytes_read = ERR_FAILED;
	return false;
    }

    bytes_read = this->m_contents->gcount ();
    if (this->m_contents->bad ()) {
	bytes_read = ERR_FAILED;
	return false;
    }

    return bytes_read > 0;
}
