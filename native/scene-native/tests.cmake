find_package(glfw3 REQUIRED)
add_executable(audio-capture-buffer-test
    ${PROJECT_SOURCE_DIR}/src/WallpaperEngine/Audio/Testing/CaptureBuffer.cpp
    ${PROJECT_SOURCE_DIR}/src/WallpaperEngine/Audio/Drivers/Recorders/PulseAudioPlaybackRecorder.cpp
    ${PROJECT_SOURCE_DIR}/src/WallpaperEngine/Audio/Drivers/Recorders/PlaybackRecorder.cpp
    ${PROJECT_SOURCE_DIR}/src/WallpaperEngine/Logging/Log.cpp)
target_include_directories(audio-capture-buffer-test PRIVATE ${PROJECT_SOURCE_DIR}/src ${PULSEAUDIO_INCLUDE_DIR})
target_link_libraries(audio-capture-buffer-test PRIVATE ${PULSEAUDIO_LIBRARY} kissfft)
target_compile_options(audio-capture-buffer-test PRIVATE -UNDEBUG)
add_test(NAME audio-capture-buffer COMMAND audio-capture-buffer-test)
add_executable(scene-syslog ${PROJECT_SOURCE_DIR}/tests/abi/scene_syslog.cpp ${PROJECT_SOURCE_DIR}/src/WallpaperEngine/Logging/Log.cpp)
target_include_directories(scene-syslog PRIVATE ${PROJECT_SOURCE_DIR}/src)
target_link_libraries(scene-syslog PRIVATE Threads::Threads)
target_compile_options(scene-syslog PRIVATE -UNDEBUG)
add_test(NAME scene-syslog COMMAND scene-syslog)
add_executable(scene-abi-contract ${PROJECT_SOURCE_DIR}/tests/abi/scene_contract.c)
set_target_properties(scene-abi-contract PROPERTIES C_STANDARD 11 C_STANDARD_REQUIRED ON)
target_link_libraries(scene-abi-contract PRIVATE scene-native)
target_compile_options(scene-abi-contract PRIVATE -UNDEBUG)
add_test(NAME scene-abi-contract COMMAND scene-abi-contract)
add_executable(scene-abi-render ${PROJECT_SOURCE_DIR}/tests/abi/scene_render.c)
set_target_properties(scene-abi-render PROPERTIES C_STANDARD 11 C_STANDARD_REQUIRED ON)
target_link_libraries(scene-abi-render PRIVATE scene-native glfw)
target_compile_options(scene-abi-render PRIVATE -UNDEBUG)
add_test(NAME scene-abi-render COMMAND scene-abi-render
    ${PROJECT_SOURCE_DIR}/tests/abi/fixtures/scene
    ${PROJECT_SOURCE_DIR}/tests/rewrite/fixtures/scene
    ${PROJECT_SOURCE_DIR}/tests/abi/fixtures/broken-shader
    ${PROJECT_SOURCE_DIR}/tests/rewrite/fixtures/authored-size
    ${PROJECT_SOURCE_DIR}/tests/abi/fixtures/clock
    ${PROJECT_SOURCE_DIR}/tests/rewrite/fixtures/parented-text
    ${PROJECT_SOURCE_DIR}/tests/abi/fixtures/parallax)
set_tests_properties(scene-abi-render PROPERTIES TIMEOUT 60)
add_executable(scene-abi-media ${PROJECT_SOURCE_DIR}/tests/abi/scene_media.c)
set_target_properties(scene-abi-media PROPERTIES C_STANDARD 11 C_STANDARD_REQUIRED ON)
target_link_libraries(scene-abi-media PRIVATE scene-native glfw)
target_compile_options(scene-abi-media PRIVATE -UNDEBUG)
add_test(NAME scene-abi-media COMMAND scene-abi-media
    ${PROJECT_SOURCE_DIR}/tests/abi/fixtures/media
    ${PROJECT_SOURCE_DIR}/tests/rewrite/fixtures/authored-size)
set_tests_properties(scene-abi-media PROPERTIES TIMEOUT 30)
add_executable(scene-abi-particle-evaluation ${PROJECT_SOURCE_DIR}/tests/abi/scene_particle_evaluation.cpp)
target_link_libraries(scene-abi-particle-evaluation PRIVATE scene-native glfw)
target_compile_options(scene-abi-particle-evaluation PRIVATE -UNDEBUG)
add_test(NAME scene-abi-particle-evaluation COMMAND scene-abi-particle-evaluation ${PROJECT_SOURCE_DIR})
set_tests_properties(scene-abi-particle-evaluation PROPERTIES TIMEOUT 30)
add_executable(scene-abi-lifecycle
    ${PROJECT_SOURCE_DIR}/tests/abi/scene_lifecycle.cpp
    ${PROJECT_SOURCE_DIR}/tests/abi/scene_script_modules.cpp)
target_link_libraries(scene-abi-lifecycle PRIVATE scene-native glfw ${CMAKE_DL_LIBS})
target_compile_options(scene-abi-lifecycle PRIVATE -UNDEBUG)
set_target_properties(scene-abi-lifecycle PROPERTIES ENABLE_EXPORTS ON)
add_test(NAME scene-abi-lifecycle COMMAND scene-abi-lifecycle
    ${PROJECT_SOURCE_DIR}/tests/rewrite/fixtures/authored-size
    ${PROJECT_SOURCE_DIR}/tests/rewrite/fixtures/parented-text
    ${PROJECT_SOURCE_DIR}/tests/rewrite/fixtures/puppet-effects
    ${PROJECT_SOURCE_DIR}/tests/abi/fixtures/clock
    ${PROJECT_SOURCE_DIR}/tests/abi/fixtures/broken-shader
    ${PROJECT_SOURCE_DIR}/tests/abi/fixtures/particle
    ${PROJECT_SOURCE_DIR}/tests/abi/fixtures/sound
    ${PROJECT_SOURCE_DIR}/tests/abi/fixtures/broken-sound
    ${PROJECT_SOURCE_DIR}/tests/abi/fixtures/media/cover.ppm)
set_tests_properties(scene-abi-lifecycle PROPERTIES TIMEOUT 120)

find_program(SCENE_READELF readelf REQUIRED)
find_program(SCENE_NM nm REQUIRED)
add_test(NAME scene-native-linkage COMMAND ${CMAKE_COMMAND}
    -DREADELF=${SCENE_READELF} -DNM=${SCENE_NM}
    -DLIBRARY=$<TARGET_FILE:scene-native>
    -P ${CMAKE_CURRENT_LIST_DIR}/check-linkage.cmake)

add_executable(scene-abi-plan ${PROJECT_SOURCE_DIR}/tests/abi/scene_plan.cpp)
target_link_libraries(scene-abi-plan PRIVATE scene-native)
target_compile_options(scene-abi-plan PRIVATE -UNDEBUG)
add_test(NAME scene-abi-plan COMMAND scene-abi-plan
    ${PROJECT_SOURCE_DIR}/tests/abi/fixtures/scene
    ${PROJECT_SOURCE_DIR}/tests/rewrite/fixtures/scene)
set_tests_properties(scene-abi-plan PROPERTIES TIMEOUT 60)
add_executable(scene-abi-plan-variants ${PROJECT_SOURCE_DIR}/tests/abi/scene_plan_variants.cpp)
target_link_libraries(scene-abi-plan-variants PRIVATE scene-native)
target_compile_options(scene-abi-plan-variants PRIVATE -UNDEBUG)
add_test(NAME scene-abi-plan-variants COMMAND scene-abi-plan-variants ${PROJECT_SOURCE_DIR})
set_tests_properties(scene-abi-plan-variants PROPERTIES TIMEOUT 60)
add_executable(scene-abi-plan-oracle ${PROJECT_SOURCE_DIR}/tests/abi/scene_plan_oracle.cpp)
target_link_libraries(scene-abi-plan-oracle PRIVATE scene-native glfw ${CMAKE_DL_LIBS})
target_compile_options(scene-abi-plan-oracle PRIVATE -UNDEBUG)
set_target_properties(scene-abi-plan-oracle PROPERTIES ENABLE_EXPORTS ON)
add_test(NAME scene-abi-plan-oracle COMMAND scene-abi-plan-oracle
    ${PROJECT_SOURCE_DIR}/tests/rewrite/fixtures/authored-size ${PROJECT_SOURCE_DIR}/tests/rewrite/fixtures/authored-size
    ${PROJECT_SOURCE_DIR}/tests/rewrite/fixtures/puppet-effects ${PROJECT_SOURCE_DIR}/tests/rewrite/fixtures/puppet-effects
    ${PROJECT_SOURCE_DIR}/tests/abi/fixtures/particle ${PROJECT_SOURCE_DIR}/tests/rewrite/fixtures/authored-size
    ${PROJECT_SOURCE_DIR}/tests/rewrite/fixtures/parented-text ${PROJECT_SOURCE_DIR}/tests/rewrite/fixtures/parented-text)
set_tests_properties(scene-abi-plan-oracle PROPERTIES TIMEOUT 60)
add_executable(scene-abi-plan-particle-bloom ${PROJECT_SOURCE_DIR}/tests/abi/scene_plan_particle_bloom.cpp)
target_link_libraries(scene-abi-plan-particle-bloom PRIVATE scene-native)
target_compile_options(scene-abi-plan-particle-bloom PRIVATE -UNDEBUG)
add_test(NAME scene-abi-plan-particle-bloom COMMAND scene-abi-plan-particle-bloom ${PROJECT_SOURCE_DIR})
set_tests_properties(scene-abi-plan-particle-bloom PROPERTIES TIMEOUT 60)
add_executable(scene-abi-plan-text ${PROJECT_SOURCE_DIR}/tests/abi/scene_plan_text.cpp)
target_link_libraries(scene-abi-plan-text PRIVATE scene-native)
target_compile_options(scene-abi-plan-text PRIVATE -UNDEBUG)
add_test(NAME scene-abi-plan-text COMMAND scene-abi-plan-text ${PROJECT_SOURCE_DIR})
set_tests_properties(scene-abi-plan-text PROPERTIES TIMEOUT 60)

add_executable(scene-shader-conversion ${PROJECT_SOURCE_DIR}/tests/abi/scene_shader_conversion.cpp)
target_link_libraries(scene-shader-conversion PRIVATE scene-native)
add_test(NAME scene-shader-conversion COMMAND scene-shader-conversion)
add_executable(scene-attach-contract ${PROJECT_SOURCE_DIR}/tests/abi/scene_attach_contract.c)
target_link_libraries(scene-attach-contract PRIVATE scene-native)
target_compile_options(scene-attach-contract PRIVATE -UNDEBUG)
add_test(NAME scene-attach-contract COMMAND scene-attach-contract)

add_executable(scene-abi-attach ${PROJECT_SOURCE_DIR}/tests/abi/scene_attach.cpp)
target_link_libraries(scene-abi-attach PRIVATE scene-native glfw ${CMAKE_DL_LIBS})
target_compile_options(scene-abi-attach PRIVATE -UNDEBUG)
set_target_properties(scene-abi-attach PROPERTIES ENABLE_EXPORTS ON)
add_test(NAME scene-abi-attach COMMAND scene-abi-attach
    ${PROJECT_SOURCE_DIR}/tests/rewrite/fixtures/authored-size
    ${PROJECT_SOURCE_DIR}/tests/rewrite/fixtures/parented-text ${PROJECT_SOURCE_DIR}/tests/rewrite/fixtures/parented-text
    ${PROJECT_SOURCE_DIR}/tests/abi/fixtures/particle ${PROJECT_SOURCE_DIR}/tests/rewrite/fixtures/authored-size
    ${PROJECT_SOURCE_DIR}/tests/rewrite/fixtures/puppet-effects ${PROJECT_SOURCE_DIR}/tests/rewrite/fixtures/puppet-effects)
# Mesa 26.1.8 llvmpipe's rectangle fast path aliases distinct scalar uniforms.
# The standalone GL repro and enabled/disabled comparison are in the stage2 evidence.
set_tests_properties(scene-abi-attach PROPERTIES TIMEOUT 120 ENVIRONMENT "LP_PERF=no_rast_linear")

add_executable(scene-abi-audio-gain ${PROJECT_SOURCE_DIR}/tests/abi/scene_audio_gain.cpp)
target_link_libraries(scene-abi-audio-gain PRIVATE scene-native glfw ${CMAKE_DL_LIBS})
target_compile_options(scene-abi-audio-gain PRIVATE -UNDEBUG)
set_target_properties(scene-abi-audio-gain PROPERTIES ENABLE_EXPORTS ON)
add_test(NAME scene-abi-audio-gain COMMAND scene-abi-audio-gain ${PROJECT_SOURCE_DIR})
set_tests_properties(scene-abi-audio-gain PROPERTIES TIMEOUT 60)

add_executable(scene-script-vector-test
    ${PROJECT_SOURCE_DIR}/src/WallpaperEngine/Scripting/Testing/Vector.cpp)
target_link_libraries(scene-script-vector-test PRIVATE scene-native qjs)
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
add_executable(scene-framebuffer-memory
    ${PROJECT_SOURCE_DIR}/tests/abi/scene_framebuffer_memory.cpp
    ${PROJECT_SOURCE_DIR}/src/WallpaperEngine/Render/CFBO.cpp
    ${PROJECT_SOURCE_DIR}/src/WallpaperEngine/Render/FBOProvider.cpp
    ${PROJECT_SOURCE_DIR}/src/WallpaperEngine/Logging/Log.cpp)
target_include_directories(scene-framebuffer-memory PRIVATE
    ${PROJECT_SOURCE_DIR}/src ${PROJECT_SOURCE_DIR}/src/External/json/include)
target_link_libraries(scene-framebuffer-memory PRIVATE glm::glm ${SCENE_GLEW_TARGET} OpenGL::OpenGL OpenGL::EGL)
target_compile_definitions(scene-framebuffer-memory PRIVATE GLEW_NO_GLU)
target_compile_options(scene-framebuffer-memory PRIVATE -UNDEBUG)
add_test(NAME scene-framebuffer-memory COMMAND scene-framebuffer-memory)
set_tests_properties(scene-framebuffer-memory PROPERTIES TIMEOUT 20)

# Native static texture sharing uses no desktop window.
add_executable(scene-texture-sharing ${PROJECT_SOURCE_DIR}/tests/abi/scene_texture_sharing.cpp)
target_link_libraries(scene-texture-sharing PRIVATE scene-native OpenGL::OpenGL OpenGL::EGL)
target_compile_options(scene-texture-sharing PRIVATE -UNDEBUG)
add_test(NAME scene-texture-sharing COMMAND scene-texture-sharing)
set_tests_properties(scene-texture-sharing PROPERTIES TIMEOUT 20)

add_executable(scene-video-recovery
    ${PROJECT_SOURCE_DIR}/tests/abi/scene_video_recovery.cpp
    ${PROJECT_SOURCE_DIR}/src/WallpaperEngine/VideoPlayback/MPV/GLPlayer.cpp)
target_include_directories(scene-video-recovery PRIVATE ${MPV_INCLUDE_DIR})
target_link_libraries(scene-video-recovery PRIVATE scene-native OpenGL::OpenGL OpenGL::EGL ${CMAKE_DL_LIBS})
target_compile_options(scene-video-recovery PRIVATE -UNDEBUG)
set_target_properties(scene-video-recovery PROPERTIES ENABLE_EXPORTS ON)
add_test(NAME scene-video-recovery COMMAND scene-video-recovery)
set_tests_properties(scene-video-recovery PROPERTIES TIMEOUT 20)

add_executable(scene-managed-audio-contract ${PROJECT_SOURCE_DIR}/tests/abi/scene_managed_audio_contract.c)
target_link_libraries(scene-managed-audio-contract PRIVATE scene-native)
target_compile_options(scene-managed-audio-contract PRIVATE -UNDEBUG)
add_test(NAME scene-managed-audio-contract COMMAND scene-managed-audio-contract)

add_executable(scene-managed-audio ${PROJECT_SOURCE_DIR}/tests/abi/scene_managed_audio.cpp)
target_link_libraries(scene-managed-audio PRIVATE scene-native glfw ${CMAKE_DL_LIBS})
target_compile_options(scene-managed-audio PRIVATE -UNDEBUG)
set_target_properties(scene-managed-audio PROPERTIES ENABLE_EXPORTS ON)
add_test(NAME scene-managed-audio COMMAND scene-managed-audio ${PROJECT_SOURCE_DIR})
set_tests_properties(scene-managed-audio PROPERTIES TIMEOUT 60)

add_executable(scene-evaluation-contract ${PROJECT_SOURCE_DIR}/tests/abi/scene_evaluation_contract.cpp)
target_link_libraries(scene-evaluation-contract PRIVATE scene-native)
target_compile_options(scene-evaluation-contract PRIVATE -UNDEBUG)
add_test(NAME scene-evaluation-contract COMMAND scene-evaluation-contract)

add_executable(scene-evaluation-abi-contract ${PROJECT_SOURCE_DIR}/tests/abi/scene_evaluation_abi_contract.c)
target_link_libraries(scene-evaluation-abi-contract PRIVATE scene-native)
target_compile_options(scene-evaluation-abi-contract PRIVATE -UNDEBUG)
add_test(NAME scene-evaluation-abi-contract COMMAND scene-evaluation-abi-contract)

add_executable(scene-evaluation-live ${PROJECT_SOURCE_DIR}/tests/abi/scene_evaluation.cpp)
target_link_libraries(scene-evaluation-live PRIVATE scene-native glfw ${CMAKE_DL_LIBS})
target_compile_options(scene-evaluation-live PRIVATE -UNDEBUG)
add_test(NAME scene-evaluation-live COMMAND scene-evaluation-live ${PROJECT_SOURCE_DIR})
set_tests_properties(scene-evaluation-live PROPERTIES TIMEOUT 45)

add_executable(media-source-test ${PROJECT_SOURCE_DIR}/src/WallpaperEngine/Testing/MediaSource.cpp)
target_link_libraries(media-source-test PRIVATE scene-native PkgConfig::SCENE_DBUS)
add_test(NAME media-no-bus COMMAND ${CMAKE_COMMAND} -E env
    DBUS_SESSION_BUS_ADDRESS=unix:path=/nonexistent/wallpaperengine-test-bus
    $<TARGET_FILE:media-source-test> --no-bus)
set_tests_properties(media-no-bus PROPERTIES TIMEOUT 15)
find_program(DBUS_RUN_SESSION dbus-run-session)
if(DBUS_RUN_SESSION)
    add_test(NAME media-session COMMAND ${DBUS_RUN_SESSION}
        --config-file=${PROJECT_SOURCE_DIR}/tests/fixtures/dbus-session.conf
        -- $<TARGET_FILE:media-source-test>)
    set_tests_properties(media-session PROPERTIES TIMEOUT 15)
endif()

add_executable(audio-playback-test ${PROJECT_SOURCE_DIR}/src/WallpaperEngine/Audio/Testing/PlaybackLifecycle.cpp)
target_link_libraries(audio-playback-test PRIVATE scene-native)
target_compile_options(audio-playback-test PRIVATE -UNDEBUG)
add_test(NAME audio-playback-lifecycle COMMAND audio-playback-test)
set_tests_properties(audio-playback-lifecycle PROPERTIES TIMEOUT 30)

add_executable(audio-capture-test ${PROJECT_SOURCE_DIR}/src/WallpaperEngine/Audio/Testing/CaptureReconnect.cpp)
target_include_directories(audio-capture-test PRIVATE ${PULSEAUDIO_INCLUDE_DIR})
target_link_libraries(audio-capture-test PRIVATE scene-native ${PULSEAUDIO_LIBRARY})
target_compile_options(audio-capture-test PRIVATE -UNDEBUG)
find_program(PULSEAUDIO_EXECUTABLE pulseaudio)
if(PULSEAUDIO_EXECUTABLE)
    add_test(NAME audio-capture-reconnect COMMAND audio-capture-test ${PULSEAUDIO_EXECUTABLE})
    set_tests_properties(audio-capture-reconnect PROPERTIES TIMEOUT 20)
endif()

add_executable(scene-script-clock-test ${PROJECT_SOURCE_DIR}/src/WallpaperEngine/Scripting/Testing/SceneClock.cpp)
target_include_directories(scene-script-clock-test PRIVATE ${PROJECT_SOURCE_DIR}/src ${WPENGINE_GENERATED_DIR})
target_link_libraries(scene-script-clock-test PRIVATE qjs)
add_test(NAME scene-script-clock COMMAND scene-script-clock-test)
set_tests_properties(scene-script-clock PROPERTIES TIMEOUT 15)

add_executable(scene-pic-decode-test
    ${PROJECT_SOURCE_DIR}/crates/scene/tests/pic_decode.c
    ${PROJECT_SOURCE_DIR}/crates/scene/src/input/embedded_image.c
    ${PROJECT_SOURCE_DIR}/crates/scene/src/input/pic.c)
target_include_directories(scene-pic-decode-test PRIVATE
    ${PROJECT_SOURCE_DIR}/crates/scene/src/input
    ${PROJECT_SOURCE_DIR}/src/External/stb)
set_target_properties(scene-pic-decode-test PROPERTIES C_STANDARD 11 C_STANDARD_REQUIRED ON)
target_compile_options(scene-pic-decode-test PRIVATE -UNDEBUG)
target_link_libraries(scene-pic-decode-test PRIVATE m)
add_test(NAME scene-pic-decode COMMAND scene-pic-decode-test)
set_tests_properties(scene-pic-decode PROPERTIES TIMEOUT 15)

add_subdirectory(${PROJECT_SOURCE_DIR}/src/External/Catch2 ${PROJECT_BINARY_DIR}/catch2 EXCLUDE_FROM_ALL)
add_executable(scene-native-unit-test
    ${PROJECT_SOURCE_DIR}/src/WallpaperEngine/Testing/Cases/PropertyParser.cpp
    ${PROJECT_SOURCE_DIR}/src/WallpaperEngine/Testing/Cases/PuppetWarp.cpp
    ${PROJECT_SOURCE_DIR}/src/WallpaperEngine/Testing/Cases/VirtualFiles.cpp
    ${PROJECT_SOURCE_DIR}/src/WallpaperEngine/Testing/Cases/PulseAudioPlayingDetector.cpp)
target_include_directories(scene-native-unit-test PRIVATE ${PULSEAUDIO_INCLUDE_DIR})
target_link_libraries(scene-native-unit-test PRIVATE scene-native Catch2::Catch2WithMain)
add_test(NAME scene-native-unit COMMAND scene-native-unit-test)
set_tests_properties(scene-native-unit PROPERTIES TIMEOUT 30)

# The observer runs only during manual testing on a dedicated output.
pkg_check_modules(SCENE_WAYLAND QUIET IMPORTED_TARGET wayland-client)
if(SCENE_WAYLAND_FOUND)
    add_executable(scene-abi-hotplug ${PROJECT_SOURCE_DIR}/tests/abi/scene_hotplug.cpp)
    target_link_libraries(scene-abi-hotplug PRIVATE scene-native OpenGL::EGL PkgConfig::SCENE_WAYLAND ${CMAKE_DL_LIBS})
    target_compile_options(scene-abi-hotplug PRIVATE -UNDEBUG)
    set_target_properties(scene-abi-hotplug PROPERTIES ENABLE_EXPORTS ON)
endif()

add_executable(scene-hotplug-state-test ${PROJECT_SOURCE_DIR}/tests/abi/hotplug_state_test.cpp)
target_compile_options(scene-hotplug-state-test PRIVATE -UNDEBUG)
add_test(NAME scene-hotplug-state COMMAND scene-hotplug-state-test)
find_program(HOTPLUG_TEST_BASH bash REQUIRED)
add_test(NAME scene-hotplug-log-write COMMAND ${HOTPLUG_TEST_BASH}
    ${PROJECT_SOURCE_DIR}/tests/abi/hotplug_log_test.sh)
set_tests_properties(scene-hotplug-state scene-hotplug-log-write PROPERTIES TIMEOUT 30)

add_executable(scene-video-dependencies ${PROJECT_SOURCE_DIR}/tests/abi/scene_video_dependencies.cpp)
target_include_directories(scene-video-dependencies PRIVATE ${PROJECT_SOURCE_DIR}/src)
target_compile_options(scene-video-dependencies PRIVATE -UNDEBUG)
add_test(NAME scene-video-dependencies COMMAND scene-video-dependencies)
