# This directory is also reached before the CLI's dependency discovery in Scene-only mode.
find_package(OpenGL REQUIRED)
find_package(GLEW REQUIRED)
find_package(Threads REQUIRED)
find_package(ZLIB REQUIRED)
find_package(SDL2 REQUIRED)
find_package(LZ4 REQUIRED)
find_package(FFMPEG REQUIRED)
find_package(Freetype REQUIRED)
find_package(Fontconfig REQUIRED)
find_package(PulseAudio REQUIRED)
find_package(PkgConfig REQUIRED)
pkg_check_modules(SCENE_DBUS REQUIRED IMPORTED_TARGET dbus-1)
# Required by MP4/video TEX assets inside a Scene, not by Video wallpaper sessions.
if(NOT MPV_FOUND)
    find_package(MPV REQUIRED)
endif()
find_package(glm REQUIRED)

if(NOT TARGET kissfft)
    set(CMAKE_POLICY_DEFAULT_CMP0077 NEW)
    set(KISSFFT_TEST OFF)
    set(KISSFFT_TOOLS OFF)
    set(KISSFFT_STATIC ON)
    set(CMAKE_POSITION_INDEPENDENT_CODE ON)
    add_subdirectory(${PROJECT_SOURCE_DIR}/src/External/kissfft ${PROJECT_BINARY_DIR}/kissfft EXCLUDE_FROM_ALL)
    unset(CMAKE_POLICY_DEFAULT_CMP0077)
endif()

if(NOT TARGET glslang)
    set(ENABLE_OPT OFF)
    set(CMAKE_POSITION_INDEPENDENT_CODE ON)
    set(SPIRV_CROSS_FORCE_PIC ON)
    add_subdirectory(${PROJECT_SOURCE_DIR}/src/External/glslang-WallpaperEngine ${PROJECT_BINARY_DIR}/glslang EXCLUDE_FROM_ALL)
    add_subdirectory(${PROJECT_SOURCE_DIR}/src/External/SPIRV-Cross-WallpaperEngine ${PROJECT_BINARY_DIR}/spirv-cross EXCLUDE_FROM_ALL)
endif()
if(NOT TARGET qjs)
    set(QJS_BUILD_EXAMPLES OFF CACHE BOOL "" FORCE)
    add_subdirectory(${PROJECT_SOURCE_DIR}/src/External/quickjs ${PROJECT_BINARY_DIR}/quickjs EXCLUDE_FROM_ALL)
endif()

set(WPENGINE_GENERATED_DIR "${CMAKE_CURRENT_BINARY_DIR}/generated")
set(WPENGINE_BUILTINS_JS "${PROJECT_SOURCE_DIR}/src/WallpaperEngine/Scripting/resources/builtins.js")
file(READ "${WPENGINE_BUILTINS_JS}" WPENGINE_SCRIPT_BUILTINS)
configure_file(
    "${PROJECT_SOURCE_DIR}/src/WallpaperEngine/Scripting/resources/Builtins.generated.h.in"
    "${WPENGINE_GENERATED_DIR}/WallpaperEngine/Scripting/Builtins.generated.h" @ONLY)
set_property(DIRECTORY APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS "${WPENGINE_BUILTINS_JS}")

include("${PROJECT_SOURCE_DIR}/CMakeModules/EmbedBloomAssets.cmake")

include(shader-toolchain.cmake)
include(sources.cmake)
list(TRANSFORM LEGACY_SCENE_SOURCES PREPEND "${PROJECT_SOURCE_DIR}/")
add_library(legacy-scene SHARED ${LEGACY_SCENE_SOURCES}
    ${PROJECT_SOURCE_DIR}/src/WallpaperEngine/ABI/Media.cpp
    ${PROJECT_SOURCE_DIR}/src/WallpaperEngine/ABI/Scene.cpp
    ${PROJECT_SOURCE_DIR}/src/WallpaperEngine/Media/DBusMediaSource.cpp
    ${PROJECT_SOURCE_DIR}/src/WallpaperEngine/Audio/Drivers/Recorders/PulseAudioPlaybackRecorder.cpp)
set_target_properties(legacy-scene PROPERTIES
    LIBRARY_OUTPUT_DIRECTORY "${PROJECT_BINARY_DIR}/lib")
# Catch references to the CLI/Web/Video even when no executable is being linked.
target_link_options(legacy-scene PRIVATE "LINKER:--no-undefined")
target_compile_definitions(legacy-scene PRIVATE ERRORONLY=${ERRORONLY})
set_source_files_properties(${PROJECT_SOURCE_DIR}/src/WallpaperEngine/Render/Planning/ConvertedShader.cpp
    PROPERTIES COMPILE_DEFINITIONS "LWE_SHADER_TOOLCHAIN_FINGERPRINT=\"${LWE_SHADER_TOOLCHAIN_FINGERPRINT}\"")
target_include_directories(legacy-scene PUBLIC
    ${PROJECT_SOURCE_DIR}/include
    ${PROJECT_SOURCE_DIR}/src
    ${PROJECT_SOURCE_DIR}/src/External/json/include
    ${SDL2_INCLUDE_DIRS}
    ${FFMPEG_INCLUDE_DIR}
    ${MPV_INCLUDE_DIR}
    PRIVATE
    ${WPENGINE_GENERATED_DIR}
    ${PROJECT_SOURCE_DIR}/src/External/glslang-WallpaperEngine
    ${PROJECT_SOURCE_DIR}/src/External/SPIRV-Cross-WallpaperEngine
    ${PROJECT_SOURCE_DIR}/src/External/MimeTypes
    ${PROJECT_SOURCE_DIR}/src/External/stb
    ${PULSEAUDIO_INCLUDE_DIR}
    ${LZ4_INCLUDE_DIR})
if(GLEW_USE_STATIC_LIBS)
    set(SCENE_GLEW_TARGET GLEW::glew_s)
else()
    set(SCENE_GLEW_TARGET GLEW::glew)
endif()
target_link_libraries(legacy-scene PUBLIC
    glm::glm Threads::Threads ${OPENGL_LIBRARIES} ${SCENE_GLEW_TARGET}
    ${SDL2_LIBRARIES} ${FFMPEG_LIBRARIES} qjs
    PRIVATE ${MPV_LIBRARY} ${ZLIB_LIBRARIES} ${LZ4_LIBRARY} Freetype::Freetype Fontconfig::Fontconfig
    glslang spirv-cross-core spirv-cross-glsl ${PULSEAUDIO_LIBRARY} kissfft PkgConfig::SCENE_DBUS)
install(TARGETS legacy-scene LIBRARY DESTINATION lib)
if(WALLPAPER_SCENE_ONLY)
    install(FILES ${PROJECT_SOURCE_DIR}/include/wallpaperengine/scene.h
        ${PROJECT_SOURCE_DIR}/include/wallpaperengine/media.h DESTINATION include/wallpaperengine)
endif()

# Managed device operations are supplied by the process-main audio service.
target_sources(legacy-scene PRIVATE ${PROJECT_SOURCE_DIR}/src/WallpaperEngine/Audio/Drivers/ManagedAudioDriver.cpp)
if(BUILD_TESTING)
    add_executable(scene-managed-audio-contract ${PROJECT_SOURCE_DIR}/tests/abi/scene_managed_audio_contract.c)
    target_link_libraries(scene-managed-audio-contract PRIVATE legacy-scene)
    target_compile_options(scene-managed-audio-contract PRIVATE -UNDEBUG)
    add_test(NAME scene-managed-audio-contract COMMAND scene-managed-audio-contract)
    find_package(glfw3 REQUIRED)
    add_executable(scene-managed-audio ${PROJECT_SOURCE_DIR}/tests/abi/scene_managed_audio.cpp)
    target_link_libraries(scene-managed-audio PRIVATE legacy-scene glfw ${CMAKE_DL_LIBS})
    target_compile_options(scene-managed-audio PRIVATE -UNDEBUG)
    set_target_properties(scene-managed-audio PROPERTIES ENABLE_EXPORTS ON)
    add_test(NAME scene-managed-audio COMMAND scene-managed-audio ${PROJECT_SOURCE_DIR})
    set_tests_properties(scene-managed-audio PROPERTIES TIMEOUT 60)
endif()
