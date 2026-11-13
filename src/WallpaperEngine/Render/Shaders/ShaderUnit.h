#pragma once

#include <memory>
#include <string>
#include <vector>

#include "GLSLContext.h"
#include "WallpaperEngine/Assets/AssetLocator.h"
#include "WallpaperEngine/Data/JSON.h"
#include "WallpaperEngine/Render/Shaders/Variables/ShaderVariable.h"
#include "nlohmann/json.hpp"

#include "WallpaperEngine/Data/Model/Types.h"

namespace WallpaperEngine::Render::Shaders {
using JSON = WallpaperEngine::Data::JSON::JSON;
using namespace WallpaperEngine::Assets;
using namespace WallpaperEngine::Data::Model;

/**
 * Represents a whole shader unit
 */
class ShaderUnit {
public:
    ShaderUnit (
	const GLSLContext::UnitType type, std::string file, std::string content, const AssetLocator& assetLocator,
	const ShaderConstantMap& constants, const TextureMap& passTextures, const TextureMap& overrideTextures,
	const ComboMap& combos, const ComboMap& overrideCombos
    );
    [[nodiscard]] std::string
    prepareSource (const ShaderUnit& linked, const ComboMap& combos, const ComboMap& overrideCombos) const;

    /**
     * @return The parameters the shader unit has as input
     */
    [[nodiscard]] const std::vector<std::unique_ptr<Variables::ShaderVariable>>& getParameters () const;
    /**
     * @return The textures this shader unit requires
     */
    [[nodiscard]] const TextureMap& getTextures () const;

private:
    struct PreprocessInputs;
    void preprocess (const PreprocessInputs& inputs);
    /**
     * Parses the input shader looking for possible combo values that are required for it to properly work
     */
    void preprocessVariables (const PreprocessInputs& inputs);
    /**
     * Parses the input shader looking for include directives to extract the full list of included files
     */
    void preprocessIncludes (const AssetLocator& assetLocator);
    /**
     * Parses the input shader looking for require directives and resolves them into generated code
     */
    void preprocessRequires ();
    /**
     * Resolves a #require module name to generated GLSL code
     *
     * @param moduleName The module to resolve (e.g. "LightingV1")
     * @return Generated GLSL code for the module, or empty string if unknown
     */
    [[nodiscard]] std::string resolveRequireModule (const std::string& moduleName) const;
    /**
     * Generates the LightingV1 module stub (PerformLighting_V1 function)
     *
     * @return GLSL code defining PerformLighting_V1
     */
    [[nodiscard]] std::string generateLightingV1 () const;
    /**
     * Adjusts vertex varyings when a workshop shader declares a narrower vertex type than its fragment peer.
     */
    [[nodiscard]] std::string applyLinkedVaryingCompatibility (std::string source, const ShaderUnit& linked) const;
    /**
     * Adjusts fragment shaders that use wide texture coordinates as vec2 values in Wallpaper Engine effects.
     */
    [[nodiscard]] std::string applyFragmentTexCoordCompatibility (std::string source) const;

    /**
     * Parses a COMBO value to add the proper define to the code
     *
     * @param content The parameter configuration
     */
    void parseComboConfiguration (const std::string& content, const PreprocessInputs& inputs);
    /**
     * Parses a parameter extra metadata created by wallpaper engine
     *
     * @param type The type of variable to parse
     * @param name The name of the variable in the shader (for actual variable declaration)
     * @param content The parameter configuration
     */
    void parseParameterConfiguration (
	const std::string& type, const std::string& name, const std::string& content, const PreprocessInputs& inputs
    );
    /**
     * The shader stage
     */
    GLSLContext::UnitType m_type;
    /**
     * The filename of this shader unit
     */
    std::string m_file;
    /**
     * Shader's content after the preprocessing step
     */
    std::string m_preprocessed;
    /**
     * The parameters the shader needs
     */
    std::vector<std::unique_ptr<Variables::ShaderVariable>> m_parameters = {};
    /**
     * The combos discovered in the pre-processing step that were not in the combos list
     */
    ComboMap m_discoveredCombos = {};
    /** The default textures to use when a texture is not applied in a given slot */
    TextureMap m_defaultTextures = {};
};
}
