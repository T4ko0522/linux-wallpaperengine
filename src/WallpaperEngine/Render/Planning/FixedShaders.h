#pragma once
namespace WallpaperEngine::Render::Planning {
inline constexpr const char* textVertex = R"glsl(
#version 330 core
layout(location = 0) in vec2 aPos;
layout(location = 1) in vec2 aUV;
uniform mat4 uMVP;
uniform sampler2D uTexture;
out vec2 vUV;
void main() {
    vUV = aUV;
    vec2 position = aPos * vec2(textureSize(uTexture, 0));
    gl_Position = uMVP * vec4(position, 0.0, 1.0);
}
)glsl";

inline constexpr const char* textFragment = R"glsl(
#version 330 core
in vec2 vUV;
uniform sampler2D uTexture;
uniform vec4 uColor;
out vec4 FragColor;
void main() {
    float coverage = texture(uTexture, vUV).r;
    FragColor = vec4(uColor.rgb, uColor.a * coverage);
}
)glsl";

inline constexpr const char* blitVertex = "#version 330\n"
					  "precision highp float;\n"
					  "in vec3 a_Position;\n"
					  "in vec2 a_TexCoord;\n"
					  "out vec2 v_TexCoord;\n"
					  "void main () {\n"
					  "gl_Position = vec4 (a_Position, 1.0);\n"
					  "v_TexCoord = a_TexCoord;\n"
					  "}";
inline constexpr const char* blitFragment = "#version 330\n"
					    "precision highp float;\n"
					    "uniform sampler2D g_Texture0;\n"
					    "in vec2 v_TexCoord;\n"
					    "out vec4 out_FragColor;\n"
					    "void main () {\n"
					    "out_FragColor = texture (g_Texture0, v_TexCoord);\n"
					    "}";
}
