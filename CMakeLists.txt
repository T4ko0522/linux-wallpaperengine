cmake_minimum_required(VERSION 3.22.1)
project(linux-wallpaperengine LANGUAGES C CXX)

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_MODULE_PATH "${CMAKE_CURRENT_SOURCE_DIR}/CMakeModules")
set(OpenGL_GL_PREFERENCE LEGACY)
set(CMAKE_EXPORT_COMPILE_COMMANDS ON)
add_compile_options($<$<COMPILE_LANGUAGE:CXX>:-Wno-narrowing>)

option(BUILD_TESTING "Build and register native Scene tests" OFF)
if(BUILD_TESTING)
    enable_testing()
endif()

add_subdirectory(native/scene-native)
