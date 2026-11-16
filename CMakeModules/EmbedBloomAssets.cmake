set(BLOOM_ASSETS_DIR "${CMAKE_CURRENT_LIST_DIR}/../src/WallpaperEngine/Assets/resources")
foreach(asset IN ITEMS effect material model)
    string(TOUPPER "${asset}" asset_upper)
    set(asset_file "${BLOOM_ASSETS_DIR}/bloom_${asset}.json")
    file(READ "${asset_file}" BLOOM_${asset_upper})
    string(STRIP "${BLOOM_${asset_upper}}" BLOOM_${asset_upper})
    if(NOT CMAKE_SCRIPT_MODE_FILE)
        set_property(DIRECTORY APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS "${asset_file}")
    endif()
endforeach()
configure_file(
    "${BLOOM_ASSETS_DIR}/BloomAssets.generated.h.in"
    "${WPENGINE_GENERATED_DIR}/WallpaperEngine/Assets/BloomAssets.generated.h" @ONLY)
