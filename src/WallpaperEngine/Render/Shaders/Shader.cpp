#include "Shader.h"

namespace WallpaperEngine::Render::Shaders {
Shader::Shader (
    const AssetLocator& assetLocator, std::string filename, const ComboMap& combos, const ComboMap& overrideCombos,
    const TextureMap& textures, const TextureMap& overrideTextures, const ShaderConstantMap& constants
) :
    m_vertex (
	GLSLContext::UnitType_Vertex, filename, assetLocator.vertexShader (filename), assetLocator, constants, textures,
	overrideTextures, combos, overrideCombos
    ),
    m_fragment (
	GLSLContext::UnitType_Fragment, filename, assetLocator.fragmentShader (filename), assetLocator, constants,
	textures, overrideTextures, combos, overrideCombos
    ),
    m_combos (combos), m_sources {
	m_vertex.prepareSource (m_fragment, combos, overrideCombos),
	m_fragment.prepareSource (m_vertex, combos, overrideCombos),
    } { }

PreparedShaderSources Shader::prepareSources () const { return this->m_sources; }

PreparedShaderSources Shader::takeSources () { return std::move (this->m_sources); }

const std::string& Shader::vertex () const { return this->m_sources.vertex; }

const std::string& Shader::fragment () const { return this->m_sources.fragment; }

const ShaderUnit& Shader::getVertex () const { return this->m_vertex; }

const ShaderUnit& Shader::getFragment () const { return this->m_fragment; }

const std::map<std::string, int>& Shader::getCombos () const { return this->m_combos; }

} // namespace WallpaperEngine::Render::Shaders
