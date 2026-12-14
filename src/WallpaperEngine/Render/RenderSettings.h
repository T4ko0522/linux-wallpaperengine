#pragma once

#include <cstdint>
#include <glm/vec2.hpp>
#include <optional>
#include <string>
#include <vector>

#include "WallpaperEngine/Input/MouseInput.h"

namespace WallpaperEngine::Render {
struct RenderSettings {
    glm::uvec2 bufferLimit { 0, 0 };
    bool disableParticles = false;
    bool disableMouseTrails = false;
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
