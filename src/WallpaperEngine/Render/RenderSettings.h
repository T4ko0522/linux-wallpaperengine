#pragma once

#include <cstdint>
#include <optional>
#include <string>
#include <vector>

#include "WallpaperEngine/Input/MouseInput.h"

namespace WallpaperEngine::Render {
struct RenderSettings {
    bool disableParticles = false;
    bool disableParallax = false;
    bool failOnObjectSetupError = false;
    struct {
	bool baseOnly = false;
	bool noSolidFinal = false;
	bool passLog = false;
	std::optional<int> objectFilter;
	std::vector<int> skipObjects;
	std::vector<int> skipEffects;
    } debug;
    struct {
	bool enabled = false;
	int volume = 0;
    } audio;
    int maximumFPS = 30;
    std::string hwdec = "auto";
};

struct RenderFrame {
    float time = 0;
    float deltaTime = 0;
    float daytime = 0;
    int64_t unixTimeMs = 0;
    uint64_t number = 0;
    glm::ivec2 outputSize { 0, 0 };
    struct {
	glm::dvec2 position { 0, 0 };
	Input::MouseClickStatus leftClick = Input::Released;
	Input::MouseClickStatus rightClick = Input::Released;
    } mouse;
};
}
