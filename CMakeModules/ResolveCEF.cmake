# Package managers can supply a pre-fetched CEF distribution.
# DownloadCEF stores its computed path as INTERNAL. Recompute it on subsequent
# configure runs so a CEF_VERSION update still selects the new distribution.
get_property(CEF_ROOT_CACHE_TYPE CACHE CEF_ROOT PROPERTY TYPE)
if((NOT CEF_ROOT OR CEF_ROOT_CACHE_TYPE STREQUAL "INTERNAL") AND DEFINED ENV{CEF_ROOT})
    # Keep shell-provided paths out of the cache so a new Nix environment is
    # picked up on reconfigure. Explicit -DCEF_ROOT still takes precedence.
    set(CEF_ROOT "$ENV{CEF_ROOT}")
    set(CEF_ROOT_CACHE_TYPE "PATH")
endif()

if(CEF_ROOT AND NOT CEF_ROOT_CACHE_TYPE STREQUAL "INTERNAL")
    if(NOT EXISTS "${CEF_ROOT}/cmake/FindCEF.cmake")
        message(FATAL_ERROR "CEF_ROOT must contain cmake/FindCEF.cmake: ${CEF_ROOT}")
    endif()
else()
    DownloadCEF("${CEF_PLATFORM}" "${CEF_VERSION}" "${CMAKE_CURRENT_BINARY_DIR}/cef")
endif()
