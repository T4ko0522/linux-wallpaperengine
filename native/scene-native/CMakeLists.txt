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
find_package(MPV REQUIRED)
find_package(glm REQUIRED)

set(CMAKE_POSITION_INDEPENDENT_CODE ON)

set(CMAKE_POLICY_DEFAULT_CMP0077 NEW)
set(KISSFFT_TEST OFF)
set(KISSFFT_TOOLS OFF)
set(KISSFFT_STATIC ON)
add_subdirectory(${PROJECT_SOURCE_DIR}/src/External/kissfft ${PROJECT_BINARY_DIR}/kissfft EXCLUDE_FROM_ALL)
unset(CMAKE_POLICY_DEFAULT_CMP0077)

set(ENABLE_OPT OFF)
set(SPIRV_CROSS_FORCE_PIC ON)
add_subdirectory(${PROJECT_SOURCE_DIR}/src/External/glslang-WallpaperEngine ${PROJECT_BINARY_DIR}/glslang EXCLUDE_FROM_ALL)
add_subdirectory(${PROJECT_SOURCE_DIR}/src/External/SPIRV-Cross-WallpaperEngine ${PROJECT_BINARY_DIR}/spirv-cross EXCLUDE_FROM_ALL)

set(QJS_BUILD_EXAMPLES OFF CACHE BOOL "" FORCE)
add_subdirectory(${PROJECT_SOURCE_DIR}/src/External/quickjs ${PROJECT_BINARY_DIR}/quickjs EXCLUDE_FROM_ALL)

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
list(TRANSFORM SCENE_NATIVE_SOURCES PREPEND "${PROJECT_SOURCE_DIR}/")
set_source_files_properties(${PROJECT_SOURCE_DIR}/crates/scene/src/input/pic.c
    PROPERTIES COMPILE_OPTIONS "-fvisibility=hidden")
add_library(scene-native SHARED ${SCENE_NATIVE_SOURCES}
    ${PROJECT_SOURCE_DIR}/crates/scene/src/input/pic.c
    ${PROJECT_SOURCE_DIR}/src/WallpaperEngine/ABI/Media.cpp
    ${PROJECT_SOURCE_DIR}/src/WallpaperEngine/ABI/Scene.cpp
    ${PROJECT_SOURCE_DIR}/src/WallpaperEngine/Media/DBusMediaSource.cpp
    ${PROJECT_SOURCE_DIR}/src/WallpaperEngine/Audio/Drivers/ManagedAudioDriver.cpp
    ${PROJECT_SOURCE_DIR}/src/WallpaperEngine/Audio/Drivers/Recorders/PulseAudioPlaybackRecorder.cpp
    ${PROJECT_SOURCE_DIR}/src/WallpaperEngine/Render/Evaluation/FrameExchange.cpp)
set_target_properties(scene-native PROPERTIES
    LIBRARY_OUTPUT_DIRECTORY "${PROJECT_BINARY_DIR}/lib")
# Catch references to the CLI/Web/Video even when no executable is being linked.
target_link_options(scene-native PRIVATE "LINKER:--no-undefined")
option(ERRORONLY "Suppress native Scene debug log messages" OFF)
target_compile_definitions(scene-native PRIVATE ERRORONLY=$<BOOL:${ERRORONLY}>)
set_source_files_properties(${PROJECT_SOURCE_DIR}/src/WallpaperEngine/Render/Planning/ConvertedShader.cpp
    PROPERTIES COMPILE_DEFINITIONS "LWE_SHADER_TOOLCHAIN_FINGERPRINT=\"${LWE_SHADER_TOOLCHAIN_FINGERPRINT}\"")
target_include_directories(scene-native PUBLIC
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
    ${PROJECT_SOURCE_DIR}/crates/scene/src/input
    ${PULSEAUDIO_INCLUDE_DIR}
    ${LZ4_INCLUDE_DIR})
if(GLEW_USE_STATIC_LIBS)
    set(SCENE_GLEW_TARGET GLEW::glew_s)
else()
    set(SCENE_GLEW_TARGET GLEW::glew)
endif()
target_link_libraries(scene-native PUBLIC
    glm::glm Threads::Threads ${OPENGL_LIBRARIES} ${SCENE_GLEW_TARGET}
    ${SDL2_LIBRARIES} ${FFMPEG_LIBRARIES} qjs
    PRIVATE ${MPV_LIBRARY} ${ZLIB_LIBRARIES} ${LZ4_LIBRARY} Freetype::Freetype Fontconfig::Fontconfig
    glslang spirv-cross-core spirv-cross-glsl ${PULSEAUDIO_LIBRARY} kissfft PkgConfig::SCENE_DBUS)
install(TARGETS scene-native LIBRARY DESTINATION lib)
install(FILES ${PROJECT_SOURCE_DIR}/include/wallpaperengine/scene.h
    ${PROJECT_SOURCE_DIR}/include/wallpaperengine/media.h DESTINATION include/wallpaperengine)

if(BUILD_TESTING)
    include(tests.cmake)
endif()
