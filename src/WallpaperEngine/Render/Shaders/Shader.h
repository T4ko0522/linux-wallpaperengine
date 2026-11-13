#pragma once

#include <string>

#include "ShaderUnit.h"

namespace WallpaperEngine::Render::Shaders {

// Owned source pair after includes, COMBOs and compatibility corrections.
// GLSL syntax and linkage are validated by the subsequent glslang conversion.
struct PreparedShaderSources {
    std::string vertex;
    std::string fragment;
};

/**
 * A basic shader loader that adds basic function definitions to every loaded shader
 */
class Shader {
public:
    struct ParameterSearchResult {
	Variables::ShaderVariable* vertex;
	Variables::ShaderVariable* fragment;
    };
    /**
     * Loads and preprocesses the shader pair with the pass configuration.
     *
     * @param assetLocator The asset locator where to ask for assets for
     * @param filename The file to load
     * @param combos Settings for the shader
     * @param overrideCombos List of override combos to use
     * @param textures The list of available textures for the shader
     * @param overrideTextures List of override textures to use
     * @param constants Default values for shader variables
     */
    Shader (
	const AssetLocator& assetLocator, std::string filename, const ComboMap& combos, const ComboMap& overrideCombos,
	const TextureMap& textures, const TextureMap& overrideTextures, const ShaderConstantMap& constants
    );
    [[nodiscard]] PreparedShaderSources prepareSources () const;
    [[nodiscard]] PreparedShaderSources takeSources ();
    [[nodiscard]] const std::string& vertex () const;
    [[nodiscard]] const std::string& fragment () const;
    /**
     * @return The vertex shader unit
     */
    [[nodiscard]] const ShaderUnit& getVertex () const;
    /**
     * @return The fragment shader unit
     */
    [[nodiscard]] const ShaderUnit& getFragment () const;
    /**
     * @return The base COMBOs supplied by the pass
     */
    [[nodiscard]] const std::map<std::string, int>& getCombos () const;
    /**
     * Searches for the given parameter in the two shader units and return whatever was found
     *
     * @param name
     * @return
     */
    [[nodiscard]] ParameterSearchResult findParameter (const std::string& name) const;

private:
    /**
     * The vertex shader unit used in this shader
     */
    ShaderUnit m_vertex;
    /**
     * The fragment shader unit used in this shader
     */
    ShaderUnit m_fragment;
    ComboMap m_combos;
    PreparedShaderSources m_sources;
};
} // namespace WallpaperEngine::Render::Shaders
