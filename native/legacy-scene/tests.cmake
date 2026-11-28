find_package(glfw3 REQUIRED)
add_executable(audio-capture-buffer-test
    src/WallpaperEngine/Audio/Testing/CaptureBuffer.cpp
    src/WallpaperEngine/Audio/Drivers/Recorders/PulseAudioPlaybackRecorder.cpp
    src/WallpaperEngine/Audio/Drivers/Recorders/PlaybackRecorder.cpp
    src/WallpaperEngine/Logging/Log.cpp)
target_include_directories(audio-capture-buffer-test PRIVATE ${PROJECT_SOURCE_DIR}/src ${PULSEAUDIO_INCLUDE_DIR})
target_link_libraries(audio-capture-buffer-test PRIVATE ${PULSEAUDIO_LIBRARY} kissfft)
target_compile_options(audio-capture-buffer-test PRIVATE -UNDEBUG)
add_test(NAME audio-capture-buffer COMMAND audio-capture-buffer-test)
add_executable(scene-syslog tests/abi/scene_syslog.cpp src/WallpaperEngine/Logging/Log.cpp)
target_include_directories(scene-syslog PRIVATE ${PROJECT_SOURCE_DIR}/src)
target_link_libraries(scene-syslog PRIVATE Threads::Threads)
target_compile_options(scene-syslog PRIVATE -UNDEBUG)
add_test(NAME scene-syslog COMMAND scene-syslog)
add_executable(scene-abi-contract tests/abi/scene_contract.c)
set_target_properties(scene-abi-contract PROPERTIES C_STANDARD 11 C_STANDARD_REQUIRED ON)
target_link_libraries(scene-abi-contract PRIVATE legacy-scene)
target_compile_options(scene-abi-contract PRIVATE -UNDEBUG)
add_test(NAME scene-abi-contract COMMAND scene-abi-contract)
add_executable(scene-abi-render tests/abi/scene_render.c)
set_target_properties(scene-abi-render PROPERTIES C_STANDARD 11 C_STANDARD_REQUIRED ON)
target_link_libraries(scene-abi-render PRIVATE legacy-scene glfw)
target_compile_options(scene-abi-render PRIVATE -UNDEBUG)
add_test(NAME scene-abi-render COMMAND scene-abi-render
    ${CMAKE_CURRENT_SOURCE_DIR}/tests/abi/fixtures/scene
    ${CMAKE_CURRENT_SOURCE_DIR}/tests/rewrite/fixtures/scene
    ${CMAKE_CURRENT_SOURCE_DIR}/tests/abi/fixtures/broken-shader
    ${CMAKE_CURRENT_SOURCE_DIR}/tests/rewrite/fixtures/authored-size
    ${CMAKE_CURRENT_SOURCE_DIR}/tests/abi/fixtures/clock
    ${CMAKE_CURRENT_SOURCE_DIR}/tests/rewrite/fixtures/parented-text)
set_tests_properties(scene-abi-render PROPERTIES TIMEOUT 60)
add_executable(scene-abi-media tests/abi/scene_media.c)
set_target_properties(scene-abi-media PROPERTIES C_STANDARD 11 C_STANDARD_REQUIRED ON)
target_link_libraries(scene-abi-media PRIVATE legacy-scene glfw)
target_compile_options(scene-abi-media PRIVATE -UNDEBUG)
add_test(NAME scene-abi-media COMMAND scene-abi-media
    ${CMAKE_CURRENT_SOURCE_DIR}/tests/abi/fixtures/media
    ${CMAKE_CURRENT_SOURCE_DIR}/tests/rewrite/fixtures/authored-size)
set_tests_properties(scene-abi-media PROPERTIES TIMEOUT 30)
add_executable(scene-abi-particle-evaluation tests/abi/scene_particle_evaluation.cpp)
target_link_libraries(scene-abi-particle-evaluation PRIVATE legacy-scene glfw)
target_compile_options(scene-abi-particle-evaluation PRIVATE -UNDEBUG)
add_test(NAME scene-abi-particle-evaluation COMMAND scene-abi-particle-evaluation ${PROJECT_SOURCE_DIR})
set_tests_properties(scene-abi-particle-evaluation PROPERTIES TIMEOUT 30)
add_executable(scene-abi-lifecycle tests/abi/scene_lifecycle.cpp)
target_link_libraries(scene-abi-lifecycle PRIVATE legacy-scene glfw ${CMAKE_DL_LIBS})
target_compile_options(scene-abi-lifecycle PRIVATE -UNDEBUG)
set_target_properties(scene-abi-lifecycle PROPERTIES ENABLE_EXPORTS ON)
add_test(NAME scene-abi-lifecycle COMMAND scene-abi-lifecycle
    ${CMAKE_CURRENT_SOURCE_DIR}/tests/rewrite/fixtures/authored-size
    ${CMAKE_CURRENT_SOURCE_DIR}/tests/rewrite/fixtures/parented-text
    ${CMAKE_CURRENT_SOURCE_DIR}/tests/rewrite/fixtures/puppet-effects
    ${CMAKE_CURRENT_SOURCE_DIR}/tests/abi/fixtures/clock
    ${CMAKE_CURRENT_SOURCE_DIR}/tests/abi/fixtures/broken-shader
    ${CMAKE_CURRENT_SOURCE_DIR}/tests/abi/fixtures/particle
    ${CMAKE_CURRENT_SOURCE_DIR}/tests/abi/fixtures/sound
    ${CMAKE_CURRENT_SOURCE_DIR}/tests/abi/fixtures/broken-sound
    ${CMAKE_CURRENT_SOURCE_DIR}/tests/abi/fixtures/media/cover.ppm)
set_tests_properties(scene-abi-lifecycle PROPERTIES TIMEOUT 120)

find_program(SCENE_READELF readelf REQUIRED)
find_program(SCENE_NM nm REQUIRED)
add_test(NAME scene-native-linkage COMMAND ${CMAKE_COMMAND}
    -DREADELF=${SCENE_READELF} -DNM=${SCENE_NM}
    -DLIBRARY=$<TARGET_FILE:legacy-scene>
    -P ${CMAKE_CURRENT_LIST_DIR}/check-linkage.cmake)

add_executable(scene-abi-plan tests/abi/scene_plan.cpp)
target_link_libraries(scene-abi-plan PRIVATE legacy-scene)
target_compile_options(scene-abi-plan PRIVATE -UNDEBUG)
add_test(NAME scene-abi-plan COMMAND scene-abi-plan
    ${CMAKE_CURRENT_SOURCE_DIR}/tests/abi/fixtures/scene
    ${CMAKE_CURRENT_SOURCE_DIR}/tests/rewrite/fixtures/scene)
set_tests_properties(scene-abi-plan PROPERTIES TIMEOUT 60)
add_executable(scene-abi-plan-variants tests/abi/scene_plan_variants.cpp)
target_link_libraries(scene-abi-plan-variants PRIVATE legacy-scene)
target_compile_options(scene-abi-plan-variants PRIVATE -UNDEBUG)
add_test(NAME scene-abi-plan-variants COMMAND scene-abi-plan-variants ${CMAKE_CURRENT_SOURCE_DIR})
set_tests_properties(scene-abi-plan-variants PROPERTIES TIMEOUT 60)
add_executable(scene-abi-plan-oracle tests/abi/scene_plan_oracle.cpp)
target_link_libraries(scene-abi-plan-oracle PRIVATE legacy-scene glfw ${CMAKE_DL_LIBS})
target_compile_options(scene-abi-plan-oracle PRIVATE -UNDEBUG)
set_target_properties(scene-abi-plan-oracle PROPERTIES ENABLE_EXPORTS ON)
add_test(NAME scene-abi-plan-oracle COMMAND scene-abi-plan-oracle
    ${CMAKE_CURRENT_SOURCE_DIR}/tests/rewrite/fixtures/authored-size ${CMAKE_CURRENT_SOURCE_DIR}/tests/rewrite/fixtures/authored-size
    ${CMAKE_CURRENT_SOURCE_DIR}/tests/rewrite/fixtures/puppet-effects ${CMAKE_CURRENT_SOURCE_DIR}/tests/rewrite/fixtures/puppet-effects
    ${CMAKE_CURRENT_SOURCE_DIR}/tests/abi/fixtures/particle ${CMAKE_CURRENT_SOURCE_DIR}/tests/rewrite/fixtures/authored-size
    ${CMAKE_CURRENT_SOURCE_DIR}/tests/rewrite/fixtures/parented-text ${CMAKE_CURRENT_SOURCE_DIR}/tests/rewrite/fixtures/parented-text)
set_tests_properties(scene-abi-plan-oracle PROPERTIES TIMEOUT 60)
add_executable(scene-abi-plan-particle-bloom tests/abi/scene_plan_particle_bloom.cpp)
target_link_libraries(scene-abi-plan-particle-bloom PRIVATE legacy-scene)
target_compile_options(scene-abi-plan-particle-bloom PRIVATE -UNDEBUG)
add_test(NAME scene-abi-plan-particle-bloom COMMAND scene-abi-plan-particle-bloom ${CMAKE_CURRENT_SOURCE_DIR})
set_tests_properties(scene-abi-plan-particle-bloom PROPERTIES TIMEOUT 60)
add_executable(scene-abi-plan-text tests/abi/scene_plan_text.cpp)
target_link_libraries(scene-abi-plan-text PRIVATE legacy-scene)
target_compile_options(scene-abi-plan-text PRIVATE -UNDEBUG)
add_test(NAME scene-abi-plan-text COMMAND scene-abi-plan-text ${CMAKE_CURRENT_SOURCE_DIR})
set_tests_properties(scene-abi-plan-text PROPERTIES TIMEOUT 60)

add_executable(scene-shader-conversion tests/abi/scene_shader_conversion.cpp)
target_link_libraries(scene-shader-conversion PRIVATE legacy-scene)
add_test(NAME scene-shader-conversion COMMAND scene-shader-conversion)
add_executable(scene-attach-contract tests/abi/scene_attach_contract.c)
target_link_libraries(scene-attach-contract PRIVATE legacy-scene)
target_compile_options(scene-attach-contract PRIVATE -UNDEBUG)
add_test(NAME scene-attach-contract COMMAND scene-attach-contract)

add_executable(scene-abi-attach tests/abi/scene_attach.cpp)
target_link_libraries(scene-abi-attach PRIVATE legacy-scene glfw ${CMAKE_DL_LIBS})
target_compile_options(scene-abi-attach PRIVATE -UNDEBUG)
set_target_properties(scene-abi-attach PROPERTIES ENABLE_EXPORTS ON)
add_test(NAME scene-abi-attach COMMAND scene-abi-attach
    ${CMAKE_CURRENT_SOURCE_DIR}/tests/rewrite/fixtures/authored-size
    ${CMAKE_CURRENT_SOURCE_DIR}/tests/rewrite/fixtures/parented-text ${CMAKE_CURRENT_SOURCE_DIR}/tests/rewrite/fixtures/parented-text
    ${CMAKE_CURRENT_SOURCE_DIR}/tests/abi/fixtures/particle ${CMAKE_CURRENT_SOURCE_DIR}/tests/rewrite/fixtures/authored-size
    ${CMAKE_CURRENT_SOURCE_DIR}/tests/rewrite/fixtures/puppet-effects ${CMAKE_CURRENT_SOURCE_DIR}/tests/rewrite/fixtures/puppet-effects)
# Mesa 26.1.8 llvmpipe's rectangle fast path aliases distinct scalar uniforms.
# The standalone GL repro and enabled/disabled comparison are in the stage2 evidence.
set_tests_properties(scene-abi-attach PROPERTIES TIMEOUT 120 ENVIRONMENT "LP_PERF=no_rast_linear")

add_executable(scene-abi-audio-gain tests/abi/scene_audio_gain.cpp)
target_link_libraries(scene-abi-audio-gain PRIVATE legacy-scene glfw ${CMAKE_DL_LIBS})
target_compile_options(scene-abi-audio-gain PRIVATE -UNDEBUG)
set_target_properties(scene-abi-audio-gain PROPERTIES ENABLE_EXPORTS ON)
add_test(NAME scene-abi-audio-gain COMMAND scene-abi-audio-gain ${CMAKE_CURRENT_SOURCE_DIR})
set_tests_properties(scene-abi-audio-gain PROPERTIES TIMEOUT 60)

add_executable(scene-script-vector-test
    ${PROJECT_SOURCE_DIR}/src/WallpaperEngine/Scripting/Testing/Vector.cpp)
target_link_libraries(scene-script-vector-test PRIVATE legacy-scene qjs)
add_test(NAME scene-script-vector COMMAND scene-script-vector-test)
set_tests_properties(scene-script-vector PROPERTIES TIMEOUT 15)

add_executable(scene-texture-animation-test
    ${PROJECT_SOURCE_DIR}/src/WallpaperEngine/Scripting/Testing/TextureAnimation.cpp)
target_include_directories(scene-texture-animation-test PRIVATE ${PROJECT_SOURCE_DIR}/src)
target_compile_options(scene-texture-animation-test PRIVATE -UNDEBUG)
add_test(NAME scene-texture-animation COMMAND scene-texture-animation-test)
set_tests_properties(scene-texture-animation PROPERTIES TIMEOUT 15)

# Surfaceless EGL avoids creating a window in the user's desktop session.
find_package(OpenGL REQUIRED COMPONENTS OpenGL EGL)
if(GLEW_USE_STATIC_LIBS)
    set(FRAMEBUFFER_GLEW_TARGET GLEW::glew_s)
else()
    set(FRAMEBUFFER_GLEW_TARGET GLEW::glew)
endif()
add_executable(scene-framebuffer-memory
    ${PROJECT_SOURCE_DIR}/tests/abi/scene_framebuffer_memory.cpp
    ${PROJECT_SOURCE_DIR}/src/WallpaperEngine/Render/CFBO.cpp
    ${PROJECT_SOURCE_DIR}/src/WallpaperEngine/Render/FBOProvider.cpp
    ${PROJECT_SOURCE_DIR}/src/WallpaperEngine/Logging/Log.cpp)
target_include_directories(scene-framebuffer-memory PRIVATE
    ${PROJECT_SOURCE_DIR}/src ${PROJECT_SOURCE_DIR}/src/External/json/include)
target_link_libraries(scene-framebuffer-memory PRIVATE glm::glm ${FRAMEBUFFER_GLEW_TARGET} OpenGL::OpenGL OpenGL::EGL)
target_compile_definitions(scene-framebuffer-memory PRIVATE GLEW_NO_GLU)
target_compile_options(scene-framebuffer-memory PRIVATE -UNDEBUG)
add_test(NAME scene-framebuffer-memory COMMAND scene-framebuffer-memory)
set_tests_properties(scene-framebuffer-memory PROPERTIES TIMEOUT 20)
