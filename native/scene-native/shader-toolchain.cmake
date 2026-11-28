# The vendored forks may be patched without changing their upstream version or
# built from a source archive without Git metadata. Key on the build inputs.
set(_shader_glslang "${PROJECT_SOURCE_DIR}/src/External/glslang-WallpaperEngine")
set(_shader_spirv_cross "${PROJECT_SOURCE_DIR}/src/External/SPIRV-Cross-WallpaperEngine")
file(GLOB_RECURSE _shader_glslang_files CONFIGURE_DEPENDS
    "${_shader_glslang}/glslang/*.cpp" "${_shader_glslang}/glslang/*.h"
    "${_shader_glslang}/glslang/*.inc" "${_shader_glslang}/glslang/CMakeLists.txt"
    "${_shader_glslang}/SPIRV/*.cpp" "${_shader_glslang}/SPIRV/*.h"
    "${_shader_glslang}/SPIRV/*.inc" "${_shader_glslang}/SPIRV/CMakeLists.txt")
file(GLOB _shader_spirv_cross_files CONFIGURE_DEPENDS
    "${_shader_spirv_cross}/spirv_*.cpp" "${_shader_spirv_cross}/spirv_*.hpp"
    "${_shader_spirv_cross}/spirv_*.h" "${_shader_spirv_cross}/spirv.hpp"
    "${_shader_spirv_cross}/GLSL.std.450.h" "${_shader_spirv_cross}/CMakeLists.txt")
set(_shader_inputs
    "${PROJECT_SOURCE_DIR}/src/WallpaperEngine/Render/Planning/ConvertedShader.cpp"
    "${PROJECT_SOURCE_DIR}/src/WallpaperEngine/Render/Shaders/GLSLContext.cpp"
    "${PROJECT_SOURCE_DIR}/src/WallpaperEngine/Render/Shaders/ShaderUnit.cpp"
    ${_shader_glslang_files} ${_shader_spirv_cross_files}
    "${_shader_glslang}/CMakeLists.txt" "${_shader_glslang}/CHANGES.md"
    "${_shader_glslang}/build_info.h.tmpl"
    "${PROJECT_SOURCE_DIR}/src/WallpaperEngine/Render/Shaders/GLSLContext.cpp"
    "${PROJECT_SOURCE_DIR}/src/WallpaperEngine/Render/Planning/ConvertedShader.cpp"
    "${PROJECT_SOURCE_DIR}/src/WallpaperEngine/Render/Planning/VariantId.h")
list(SORT _shader_inputs)
set_property(DIRECTORY APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS ${_shader_inputs})
set(_shader_fingerprint_input "${CMAKE_CXX_COMPILER_ID}/${CMAKE_CXX_COMPILER_VERSION}/${CMAKE_SYSTEM_NAME}/${CMAKE_SYSTEM_PROCESSOR}")
string(APPEND _shader_fingerprint_input "\n${CMAKE_CXX_FLAGS}/${ENABLE_OPT}/${ENABLE_HLSL}/${ENABLE_SPIRV}")
foreach(_shader_input IN LISTS _shader_inputs)
    file(RELATIVE_PATH _shader_relative "${PROJECT_SOURCE_DIR}" "${_shader_input}")
    file(SHA256 "${_shader_input}" _shader_digest)
    string(APPEND _shader_fingerprint_input "\n${_shader_relative}=${_shader_digest}")
endforeach()
string(SHA256 LWE_SHADER_TOOLCHAIN_FINGERPRINT "${_shader_fingerprint_input}")
