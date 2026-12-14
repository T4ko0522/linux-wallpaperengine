#include "CPass.h"
#include "WallpaperEngine/Render/Planning/BlendVideoInputs.h"
#include "WallpaperEngine/Render/Planning/BorrowedPrograms.h"
#include "WallpaperEngine/Render/Planning/PassInputs.h"
#include "WallpaperEngine/Render/Planning/ScenePlan.h"
#include "WallpaperEngine/Render/Planning/VariantId.h"
#include <algorithm>
#include <climits>
#include <sstream>
#include <utility>

#include "WallpaperEngine/Render/Helpers/ContextAware.h"

#include "WallpaperEngine/Audio/Drivers/Recorders/PlaybackRecorder.h"
#include "WallpaperEngine/Data/Model/Effect.h"
#include "WallpaperEngine/Data/Model/Material.h"
#include "WallpaperEngine/Data/Utils/ScopeGuard.h"

#include "WallpaperEngine/Render/CFBO.h"
#include "WallpaperEngine/Render/Objects/CImage.h"
#include "WallpaperEngine/Render/Wallpapers/CScene.h"
#include "WallpaperEngine/Scripting/ScriptEngine.h"

#include "WallpaperEngine/Render/Shaders/Variables/ShaderVariable.h"
#include "WallpaperEngine/Render/Shaders/Variables/ShaderVariableFloat.h"
#include "WallpaperEngine/Render/Shaders/Variables/ShaderVariableInteger.h"
#include "WallpaperEngine/Render/Shaders/Variables/ShaderVariableVector2.h"
#include "WallpaperEngine/Render/Shaders/Variables/ShaderVariableVector3.h"
#include "WallpaperEngine/Render/Shaders/Variables/ShaderVariableVector4.h"

#include "WallpaperEngine/Logging/Log.h"

using namespace WallpaperEngine;
using namespace WallpaperEngine::Render;
using namespace WallpaperEngine::Render::Objects;

using namespace WallpaperEngine::Render::Shaders::Variables;
using namespace WallpaperEngine::Render::Objects::Effects;
using WallpaperEngine::Data::Utils::ScopeGuard;

const TextureMap DEFAULT_BINDS = {};
const ImageEffectPassOverride DEFAULT_OVERRIDE = {};

namespace {
bool isIntegerUniform (GLenum type) {
    return type == GL_INT || type == GL_BOOL || type == GL_SAMPLER_2D || type == GL_SAMPLER_2D_SHADOW
	|| type == GL_INT_SAMPLER_2D || type == GL_UNSIGNED_INT_SAMPLER_2D;
}

GLenum shaderVariableType (const ShaderVariable& variable) {
    if (variable.is<ShaderVariableFloat> ()) {
	return GL_FLOAT;
    }
    if (variable.is<ShaderVariableInteger> ()) {
	return GL_INT;
    }
    if (variable.is<ShaderVariableVector2> ()) {
	return GL_FLOAT_VEC2;
    }
    if (variable.is<ShaderVariableVector3> ()) {
	return GL_FLOAT_VEC3;
    }
    if (variable.is<ShaderVariableVector4> ()) {
	return GL_FLOAT_VEC4;
    }
    return GL_NONE;
}

std::string textureSizeLabel (const std::shared_ptr<const TextureProvider>& texture) {
    if (texture == nullptr) {
	return "<null>";
    }

    return std::to_string (texture->getRealWidth ()) + "x" + std::to_string (texture->getRealHeight ());
}
}

CPass::CPass (
    CRenderable& renderable, std::shared_ptr<const FBOProvider> fboProvider, const MaterialPass& pass,
    std::optional<std::reference_wrapper<const ImageEffectPassOverride>> override,
    std::optional<std::reference_wrapper<const TextureMap>> binds,
    std::optional<std::reference_wrapper<std::string>> target, std::string_view plannedPass
) :
    Helpers::ContextAware (renderable), m_renderable (renderable), m_fboProvider (std::move (fboProvider)),
    m_pass (pass), m_binds (binds.has_value () ? binds.value ().get () : DEFAULT_BINDS),
    m_override (override.has_value () ? override.value ().get () : DEFAULT_OVERRIDE), m_target (target),
    m_blendingmode (pass.blending), m_vao (GL_NONE) {
    m_timelinePass = plannedPass;
    this->setupProgram (plannedPass);
    if (auto* image = dynamic_cast<CImage*> (&renderable); image && !plannedPass.empty ()) {
	auto& engine = renderable.getScene ().getScriptEngine ();
	m_timelineCursors = engine.registerShaderTimelines (*image, m_pass.constants, m_override.constants);
    }
    glGenVertexArrays (1, &m_vao);
}

CPass::~CPass () {
    glDeleteVertexArrays (1, &m_vao);
    GLint currentProgram = GL_NONE;
    glGetIntegerv (GL_CURRENT_PROGRAM, &currentProgram);
    if (static_cast<GLuint> (currentProgram) == this->m_programID) {
	glUseProgram (GL_NONE);
    }
    if (this->m_ownedShader) {
	glDeleteProgram (this->m_programID);
    }
}

std::shared_ptr<const TextureProvider> CPass::resolveTexture (
    std::shared_ptr<const TextureProvider> expected, int index, std::shared_ptr<const TextureProvider> previous
) {
    if (expected == nullptr) {
	if (const auto it = this->m_fbos.find (index); it != this->m_fbos.end ()) {
	    expected = it->second;
	}
    }

    // first check in the binds and replace it if necessary
    const auto it = this->m_binds.find (index);

    if (it == this->m_binds.end ()) {
	return expected;
    }

    // a bind named "previous" is just another way of telling it to use whatever texture there was already
    if (it->second == "previous") {
	return this->m_previousInput ?: (previous ?: expected);
    }

    // the bind actually has a name, search the FBO in the effect and return it
    return this->resolveFBO (it->second);
}

std::shared_ptr<const CFBO> CPass::resolveFBO (const std::string& name) const {
    auto fbo = this->m_fboProvider->find (name);

    if (fbo == nullptr) {
	sLog.exception ("Tried to resolve and FBO without any luck: ", name);
    }

    return fbo;
}

void CPass::setupRenderFramebuffer () const {
    // set the framebuffer we're drawing to
    glBindFramebuffer (GL_FRAMEBUFFER, this->m_drawTo->getFramebuffer ());

    // set proper viewport based on what we're drawing to
    glViewport (0, 0, this->m_drawTo->getRealWidth (), this->m_drawTo->getRealHeight ());

    // set texture blending
    switch (this->getBlendingMode ()) {
	// Single-sample scene targets approximate sample coverage with source alpha.
	case BlendingMode_AlphaToCoverage:
	case BlendingMode_Translucent:
	    glEnable (GL_BLEND);
	    glBlendFuncSeparate (GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA, GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA);
	    break;
	case BlendingMode_Additive:
	    glEnable (GL_BLEND);
	    glBlendFuncSeparate (GL_SRC_ALPHA, GL_ONE, GL_SRC_ALPHA, GL_ONE);
	    break;
	case BlendingMode_Normal:
	    glEnable (GL_BLEND);
	    glBlendFuncSeparate (GL_ONE, GL_ZERO, GL_ONE, GL_ZERO);
	    break;
	default:
	    glDisable (GL_BLEND);
	    break;
    }

    switch (this->m_pass.depthtest) {
	case DepthtestMode_Enabled:
	    glEnable (GL_DEPTH_TEST);
	    glDepthFunc (GL_LEQUAL);
	    break;
	case DepthtestMode_Disabled:
	default:
	    glDisable (GL_DEPTH_TEST);
	    break;
    }

    switch (this->m_pass.cullmode) {
	case CullingMode_Normal:
	    glEnable (GL_CULL_FACE);
	    break;

	case CullingMode_Disable:
	default:
	    glDisable (GL_CULL_FACE);
	    break;
    }

    switch (this->m_pass.depthwrite) {
	case DepthwriteMode_Enabled:
	    glDepthMask (true);
	    break;

	case DepthwriteMode_Disabled:
	default:
	    glDepthMask (false);
	    break;
    }
}

void CPass::setupRenderTexture () {
    // use the shader we have registered
    glUseProgram (this->m_programID);

    auto texture0 = this->resolveTexture0 ();
    const auto animation = this->resolveTextureAnimationState (texture0);

    this->bindTextureUnit (0, texture0, animation.currentTexture);
    this->bindTextureOverrides (animation.currentTexture, texture0);

    if (texture0 != nullptr) {
	this->m_texture0Resolution = *texture0->getResolution ();
    }

    // used in animations when one of the frames is vertical instead of horizontal
    // rotation with translation = origin and end of the image to display
    if (this->g_Texture0Rotation != -1) {
	glUniform4f (
	    this->g_Texture0Rotation, animation.rotation.x, animation.rotation.y, animation.rotation.z,
	    animation.rotation.w
	);
    }
    // this actually picks the origin point of the image from the atlast
    if (this->g_Texture0Translation != -1) {
	glUniform2f (this->g_Texture0Translation, animation.translation.x, animation.translation.y);
    }
}

std::shared_ptr<const TextureProvider> CPass::resolveTexture0 () {
    auto texture0 = this->resolveTexture (this->m_input, 0, this->m_input);
    const auto it = this->m_textures.find (0);

    if (it == this->m_textures.end ()) {
	return texture0;
    }

    for (auto chain = it->second; chain != nullptr; chain = chain->next) {
	texture0 = chain->texture;

	if (texture0 == nullptr) {
	    if (this->m_previousInput != nullptr && this->m_previousInput->isReady ()) {
		return this->m_previousInput;
	    }

	    if (this->m_input != nullptr && this->m_input->isReady ()) {
		return this->m_input;
	    }
	} else if (texture0->isReady ()) {
	    return texture0;
	}
    }

    // got to the end of the chain, use previous input or current input if available
    if (this->m_previousInput != nullptr && this->m_previousInput->isReady ()) {
	return this->m_previousInput;
    }

    // last resort, doesn't matter if the input is ready or not
    return this->m_input;
}

CPass::TextureAnimationState
CPass::resolveTextureAnimationState (const std::shared_ptr<const TextureProvider>& texture) const {
    TextureAnimationState state;

    if (texture == nullptr || !texture->isAnimated ()) {
	return state;
    }

    const auto& frames = texture->getFrames ();
    uint32_t selected = UINT32_MAX;
    const double sceneTime = getContext ().getFrame ().time;
    const bool albedo = texture == m_renderable.getTexture ();
    const auto& clock = m_renderable.textureAnimation ();
    const double animationTime = albedo ? clock.time (sceneTime) : sceneTime;
    const auto forced = albedo ? clock.forcedFrame (sceneTime) : std::nullopt;
    if (forced && *forced < frames.size ()) {
	selected = *forced;
    } else if (const auto& evaluate = m_renderable.getScene ().evaluateTextureAnimation) {
	if (m_animationTexture.lock () != texture) {
	    m_animationDurations.clear ();
	    for (const auto& frame : frames) {
		m_animationDurations.push_back (frame->frametime);
	    }
	    m_animationTexture = texture;
	}
	selected = evaluate (animationTime, m_renderable.getAnimationDurations (), m_animationDurations);
    } else {
	double remaining = fmod (animationTime, m_renderable.getAnimationTime ());
	for (uint32_t index = 0; index < frames.size (); ++index) {
	    remaining -= frames[index]->frametime;
	    if (!(remaining > 0.0)) {
		selected = index;
		break;
	    }
	}
    }
    if (selected != UINT32_MAX) {
	const auto& frameCur = frames.at (selected);

	state.currentTexture = frameCur->frameNumber;
	state.translation.x = frameCur->x / texture->getTextureWidth (state.currentTexture);
	state.translation.y = frameCur->y / texture->getTextureHeight (state.currentTexture);

	state.rotation.x = frameCur->width1 / static_cast<float> (texture->getTextureWidth (state.currentTexture));
	state.rotation.y = frameCur->width2 / static_cast<float> (texture->getTextureWidth (state.currentTexture));
	state.rotation.z = frameCur->height2 / static_cast<float> (texture->getTextureHeight (state.currentTexture));
	state.rotation.w = frameCur->height1 / static_cast<float> (texture->getTextureHeight (state.currentTexture));
    }

    return state;
}

void CPass::bindTextureUnit (int index, const std::shared_ptr<const TextureProvider>& texture, uint32_t frame) const {
    if (texture == nullptr) {
	return;
    }

    glActiveTexture (GL_TEXTURE0 + index);
    glBindTexture (GL_TEXTURE_2D, texture->getTextureID (frame));
}

std::shared_ptr<const TextureProvider> CPass::resolveOverrideTexture (std::shared_ptr<TextureChainEntry> chain) const {
    auto expectedTexture = chain->texture;

    do {
	if (expectedTexture == nullptr) {
	    if (this->m_previousInput != nullptr && this->m_previousInput->isReady ()) {
		expectedTexture = this->m_previousInput;
		break;
	    }

	    if (this->m_input != nullptr && this->m_input->isReady ()) {
		expectedTexture = this->m_input;
		break;
	    }
	} else if (expectedTexture->isReady ()) {
	    break;
	}

	chain = chain->next;
	expectedTexture = chain == nullptr ? nullptr : chain->texture;
    } while (chain != nullptr);

    if (expectedTexture == nullptr && this->m_previousInput != nullptr && this->m_previousInput->isReady ()) {
	expectedTexture = this->m_previousInput;
    }

    if (expectedTexture == nullptr) {
	expectedTexture = this->m_input;
    }

    return expectedTexture;
}

void CPass::bindTextureOverrides (uint32_t currentTexture, std::shared_ptr<const TextureProvider>& texture0) const {
    for (const auto& [index, chain] : this->m_textures) {
	auto texture = resolveOverrideTexture (chain);
	this->bindTextureUnit (index, texture, index == 0 ? currentTexture : 0);
	if (index == 0) {
	    texture0 = texture;
	}
    }
}

bool CPass::unusedBlendInput (int index) const {
    if (!m_knownRgbBlend || index < 1 || index > 6) {
	return false;
    }
    const auto name = index == 1 ? std::string ("g_Multiply") : "g_Multiply" + std::to_string (index);
    const auto location = glGetUniformLocation (m_programID, name.c_str ());
    if (location < 0) {
	return false;
    }
    float multiply;
    glGetUniformfv (m_programID, location, &multiply);
    return Planning::blendVideoInputUnused (m_knownRgbBlend, index, multiply);
}

void CPass::updateTextures () {
    if (const auto texture = resolveTexture0 ()) {
	texture->update ();
    }
    for (const auto& [index, chain] : m_textures) {
	if (const auto texture = resolveOverrideTexture (chain); texture && !unusedBlendInput (index)) {
	    texture->update ();
	}
    }
}

const void* CPass::uniformAddress (UniformType type, const void* value) {
    switch (type) {
	case Vector2:
	    return glm::value_ptr (*static_cast<const glm::vec2*> (value));
	case Vector3:
	    return glm::value_ptr (*static_cast<const glm::vec3*> (value));
	case Vector4:
	    return glm::value_ptr (*static_cast<const glm::vec4*> (value));
	case Matrix3:
	    return glm::value_ptr (*static_cast<const glm::mat3*> (value));
	case Matrix4:
	    return glm::value_ptr (*static_cast<const glm::mat4*> (value));
	default:
	    return value;
    }
}

void CPass::uploadUniform (GLint id, UniformType type, GLsizei count, const void* values) {
    switch (type) {
	case Double:
	    glUniform1dv (id, count, static_cast<const double*> (values));
	    break;
	case Float:
	    glUniform1fv (id, count, static_cast<const float*> (values));
	    break;
	case Integer:
	    glUniform1iv (id, count, static_cast<const int*> (values));
	    break;
	case Vector4:
	    glUniform4fv (id, count, static_cast<const float*> (values));
	    break;
	case Vector3:
	    glUniform3fv (id, count, static_cast<const float*> (values));
	    break;
	case Vector2:
	    glUniform2fv (id, count, static_cast<const float*> (values));
	    break;
	case Matrix4:
	    glUniformMatrix4fv (id, count, GL_FALSE, static_cast<const float*> (values));
	    break;
	case Matrix3:
	    glUniformMatrix3fv (id, count, GL_FALSE, static_cast<const float*> (values));
	    break;
    }
}

void CPass::setupRenderReferenceUniforms () {
    for (const auto& value : this->m_referenceUniforms | std::views::values) {
	uploadUniform (value->id, value->type, 1, uniformAddress (value->type, *value->value));
    }
}

void CPass::setupRenderUniforms () {
    for (const auto& value : this->m_uniforms | std::views::values) {
	uploadUniform (value->id, value->type, value->count, uniformAddress (value->type, value->value));
    }
    const auto& scene = m_renderable.getScene ();
    if (!scene.evaluateUniform) {
	return;
    }
    for (const auto& [uniformName, constant] : m_timelineUniforms) {
	const auto uniform = m_uniforms.find (uniformName);
	if (uniform == m_uniforms.end ()) {
	    continue;
	}
	const auto cursor = m_timelineCursors.find (constant);
	const auto time = cursor == m_timelineCursors.end ()
	    ? std::optional { scene.getTime () }
	    : scene.getScriptEngine ().timelineElapsed (cursor->second);
	if (!time) {
	    continue;
	}
	const auto values = scene.evaluateUniform (m_renderable.getId (), m_timelinePass, constant, *time);
	if (!values) {
	    continue;
	}
	const auto& entry = *uniform->second;
	if (entry.count != 1) {
	    continue;
	}
	if (entry.type == Integer) {
	    const auto value = static_cast<int> (std::clamp<double> ((*values)[0], INT_MIN, INT_MAX));
	    uploadUniform (entry.id, entry.type, 1, &value);
	} else if (entry.type == Float || entry.type == Vector2 || entry.type == Vector3 || entry.type == Vector4) {
	    uploadUniform (entry.id, entry.type, 1, values->data ());
	}
    }
}

void CPass::restoreUniformDefaults () const {
    for (const auto& uniform : m_uniformDefaults) {
	std::visit (
	    [&uniform] (const auto& values) {
		uploadUniform (uniform.id, uniform.type, uniform.count, values.data ());
	    },
	    uniform.values
	);
    }
}

void CPass::finishSetup () {
    if (m_ownedShader) {
	return;
    }

    // One prepared program can serve passes with different uniform bindings.
    // Preserve its linked defaults for uniforms and array elements a pass does
    // not write. Every draw restores exactly the elements it changed, so even
    // a later attach observes the original values.
    const auto capture = [this] (const std::string& name, GLint id, UniformType type, GLsizei count) -> GLsizei {
	if (id < 0) {
	    return 0;
	}
	const char* uniformName = name.c_str ();
	GLuint index = GL_INVALID_INDEX;
	glGetUniformIndices (m_programID, 1, &uniformName, &index);
	if (index == GL_INVALID_INDEX) {
	    throw std::runtime_error ("prepared program has no uniform reflection for " + name);
	}

	GLint actualType = 0;
	GLint activeCount = 0;
	glGetActiveUniformsiv (m_programID, 1, &index, GL_UNIFORM_TYPE, &actualType);
	glGetActiveUniformsiv (m_programID, 1, &index, GL_UNIFORM_SIZE, &activeCount);
	GLenum expectedType = GL_NONE;
	size_t components = 1;
	switch (type) {
	    case Integer:
		expectedType = GL_INT;
		break;
	    case Float:
		expectedType = GL_FLOAT;
		break;
	    case Double:
		expectedType = GL_DOUBLE;
		break;
	    case Vector2:
		expectedType = GL_FLOAT_VEC2;
		components = 2;
		break;
	    case Vector3:
		expectedType = GL_FLOAT_VEC3;
		components = 3;
		break;
	    case Vector4:
		expectedType = GL_FLOAT_VEC4;
		components = 4;
		break;
	    case Matrix3:
		expectedType = GL_FLOAT_MAT3;
		components = 9;
		break;
	    case Matrix4:
		expectedType = GL_FLOAT_MAT4;
		components = 16;
		break;
	}
	const bool integerBinding = type == Integer && isIntegerUniform (actualType);
	if ((!integerBinding && static_cast<GLenum> (actualType) != expectedType) || activeCount < 1) {
	    throw std::runtime_error ("prepared program uniform is incompatible with renderer binding: " + name);
	}
	const bool isArray = glGetUniformLocation (m_programID, (name + "[0]").c_str ()) == id;
	if (!isArray && count != 1) {
	    throw std::runtime_error ("prepared program uniform must be an array: " + name);
	}
	// The driver may optimize away a tail of an otherwise correctly sized array.
	count = std::min (count, activeCount);
	UniformDefault uniform { id, type, count, {} };
	if (type == Integer) {
	    uniform.values = std::vector<GLint> (count);
	} else if (type == Double) {
	    if (!glGetUniformdv || !glUniform1dv) {
		throw std::runtime_error ("prepared program requires double uniform support: " + name);
	    }
	    uniform.values = std::vector<GLdouble> (count);
	} else {
	    uniform.values = std::vector<GLfloat> (components * count);
	}
	for (GLsizei i = 0; i < count; ++i) {
	    const GLint location
		= i == 0 ? id : glGetUniformLocation (m_programID, (name + "[" + std::to_string (i) + "]").c_str ());
	    if (location < 0) {
		throw std::runtime_error ("prepared program uniform array has a missing location: " + name);
	    }
	    if (type == Integer) {
		glGetUniformiv (m_programID, location, std::get<std::vector<GLint>> (uniform.values).data () + i);
	    } else if (type == Double) {
		glGetUniformdv (m_programID, location, std::get<std::vector<GLdouble>> (uniform.values).data () + i);
	    } else {
		glGetUniformfv (
		    m_programID, location, std::get<std::vector<GLfloat>> (uniform.values).data () + components * i
		);
	    }
	}
	m_uniformDefaults.push_back (std::move (uniform));
	return count;
    };
    for (const auto& value : m_uniforms | std::views::values) {
	value->count = capture (value->name, value->id, value->type, value->count);
    }
    for (const auto& value : m_referenceUniforms | std::views::values) {
	capture (value->name, value->id, value->type, 1);
    }
    capture ("g_Texture0Rotation", g_Texture0Rotation, Vector4, 1);
    capture ("g_Texture0Translation", g_Texture0Translation, Vector2, 1);
}

void CPass::setupRenderAttributes () const {
    if (this->m_setupAttribsCallback) {
	this->m_setupAttribsCallback ();
	return;
    }

    for (const auto& cur : this->m_attribs) {
	glEnableVertexAttribArray (cur->id);
	glBindBuffer (GL_ARRAY_BUFFER, *cur->value);
	glVertexAttribPointer (cur->id, cur->elements, cur->type, GL_FALSE, 0, nullptr);

#if !NDEBUG
	glObjectLabel (
	    GL_BUFFER, *cur->value, -1,
	    ("Image " + std::to_string (this->m_renderable.getId ()) + " Pass " + this->m_pass.shader + " " + cur->name)
		.c_str ()
	);
#endif /* DEBUG */
    }
}

void CPass::renderGeometry () const {
    if (this->m_drawGeometryCallback) {
	this->m_drawGeometryCallback ();
	return;
    }

    // start actual rendering now
    glBindBuffer (GL_ARRAY_BUFFER, this->a_Position);
    glDrawArrays (GL_TRIANGLES, 0, 6);
}

void CPass::cleanupRenderSetup () {
    if (this->m_cleanupAttribsCallback) {
	this->m_cleanupAttribsCallback ();
    } else {
	// disable vertex attribs array
	for (const auto& cur : this->m_attribs) {
	    glDisableVertexAttribArray (cur->id);
	}
    }

    // unbind all the used textures
    glActiveTexture (GL_TEXTURE0);
    glBindTexture (GL_TEXTURE_2D, 0);

    // continue on the map from the second texture
    for (const auto& index : this->m_textures | std::views::keys) {
	glActiveTexture (GL_TEXTURE0 + index);
	glBindTexture (GL_TEXTURE_2D, 0);
    }
}

void CPass::render (bool sourceImagePass) {
    // set the VAO for now
    glBindVertexArray (this->m_vao);

    const auto& debug = this->getContext ().getSettings ().debug;
    if (debug.passLog) {
	sLog.diagnostic (
	    "Render pass object=", this->m_renderable.getId (), " shader=", this->m_pass.shader,
	    " target=", this->m_target.has_value () ? this->m_target.value ().get () : std::string ("<screen/local>"),
	    " drawTo=", this->m_drawTo ? this->m_drawTo->getName () : std::string ("<null>"),
	    " drawSize=", textureSizeLabel (this->m_drawTo), " inputSize=", textureSizeLabel (this->m_input)
	);
	for (const auto* uniformName : { "g_TintColor", "g_CompositeColor", "g_BlendAlpha", "g_CompositeAlpha" }) {
	    const auto uniform = this->m_uniforms.find (uniformName);
	    if (uniform == this->m_uniforms.end ()) {
		continue;
	    }

	    switch (uniform->second->type) {
		case Vector3:
		    {
			const auto* v = static_cast<const glm::vec3*> (uniform->second->value);
			sLog.diagnostic ("  uniform ", uniformName, "=", v->x, " ", v->y, " ", v->z);
			break;
		    }
		case Float:
		    {
			const auto* v = static_cast<const float*> (uniform->second->value);
			sLog.diagnostic ("  uniform ", uniformName, "=", *v);
			break;
		    }
		default:
		    break;
	    }
	}
    }

    if (this->m_drawTo == nullptr) {
	sLog.error ("Skipping render pass for object ", this->m_renderable.getId (), ": no destination FBO set");
	return;
    }

    if (this->m_input == nullptr) {
	sLog.error ("Skipping render pass for object ", this->m_renderable.getId (), ": no input texture set");
	return;
    }

    if (m_imageTintWithOpacity) {
	*m_imageTintWithOpacity = m_renderable.getColor4 ();
	if (sourceImagePass) {
	    // Later passes read the opacity already stored in the layer texture.
	    m_imageTintWithOpacity->a *= m_renderable.getUserAlpha ();
	}
    }
    if (m_knownRgbBlend) {
	glUseProgram (m_programID);
	this->setupRenderUniforms ();
	this->setupRenderReferenceUniforms ();
    }
    this->updateTextures ();
    this->setupRenderFramebuffer ();
    glBindVertexArray (this->m_vao);
    ScopeGuard restoreUniforms ([this] { this->restoreUniformDefaults (); });
    this->setupRenderTexture ();
    this->setupRenderUniforms ();
    this->setupRenderReferenceUniforms ();
    this->setupRenderAttributes ();
    this->renderGeometry ();
    this->cleanupRenderSetup ();
}

std::shared_ptr<const FBOProvider> CPass::getFBOProvider () const { return this->m_fboProvider; }

const CRenderable& CPass::getRenderable () const { return this->m_renderable; }

void CPass::setDestination (std::shared_ptr<const CFBO> drawTo) { this->m_drawTo = std::move (drawTo); }

void CPass::setInput (std::shared_ptr<const TextureProvider> input) { this->m_input = std::move (input); }

void CPass::setPreviousInput (std::shared_ptr<const TextureProvider> input) {
    this->m_previousInput = std::move (input);
}

void CPass::setModelViewProjectionMatrix (const glm::mat4* projection) {
    this->m_modelViewProjectionMatrix = projection;
}

void CPass::setModelViewProjectionMatrixInverse (const glm::mat4* projection) {
    this->m_modelViewProjectionMatrixInverse = projection;
}

void CPass::setModelMatrix (const glm::mat4* model) { this->m_modelMatrix = model; }

void CPass::setViewProjectionMatrix (const glm::mat4* viewProjection) { this->m_viewProjectionMatrix = viewProjection; }

void CPass::setBlendingMode (BlendingMode blendingmode) { this->m_blendingmode = blendingmode; }

BlendingMode CPass::getBlendingMode () const { return this->m_blendingmode; }

void CPass::setTexCoord (GLuint texcoord) { this->a_TexCoord = texcoord; }

void CPass::setPosition (GLuint position) { this->a_Position = position; }

const MaterialPass& CPass::getPass () const { return this->m_pass; }

std::optional<std::reference_wrapper<std::string>> CPass::getTarget () const { return this->m_target; }

Render::Shaders::Shader* CPass::getShader () const { return this->m_shader; }

GLuint CPass::getProgramID () const { return this->m_programID; }

void CPass::setGeometryCallback (
    GeometryCallback setupAttribs, GeometryCallback drawGeometry, GeometryCallback cleanupAttribs
) {
    this->m_setupAttribsCallback = std::move (setupAttribs);
    this->m_drawGeometryCallback = std::move (drawGeometry);
    this->m_cleanupAttribsCallback = std::move (cleanupAttribs);
}

GLuint CPass::compileShader (const char* shader, GLuint type) {
    // reserve shaders in OpenGL
    const GLuint shaderID = glCreateShader (type);
    ScopeGuard releaseShader ([shaderID] { glDeleteShader (shaderID); });

    glShaderSource (shaderID, 1, &shader, nullptr);
    glCompileShader (shaderID);

    GLint result = GL_FALSE;
    int infoLogLength = 0;

    // ensure the vertex shader was correctly compiled
    glGetShaderiv (shaderID, GL_COMPILE_STATUS, &result);
    glGetShaderiv (shaderID, GL_INFO_LOG_LENGTH, &infoLogLength);

    if (infoLogLength > 0) {
	std::string logBuffer (infoLogLength, '\0');
	// get information about the error
	glGetShaderInfoLog (shaderID, infoLogLength, nullptr, logBuffer.data ());
	// throw an exception about the issue
	std::stringstream buffer;
	buffer << logBuffer << std::endl << "Compiled source code:" << std::endl << shader;
	if (result == GL_FALSE) {
	    // shader compilation failed completely, throw an exception
	    sLog.exception (buffer.str ());
	} else {
	    // some warning was emitted, log the error and keep chuging along
	    sLog.error (buffer.str ());
	}
    }

    if (result != GL_TRUE) {
	sLog.exception ("Shader compilation failed");
    }

    releaseShader.cancel ();
    return shaderID;
}

void CPass::setupProgram (std::string_view plannedPass) {
    // ensure the constants are defined
    const auto texture0 = this->m_renderable.getTexture ();

    const auto combos = Planning::passCombos (this->m_pass, texture0 ? texture0->getFormat () : TextureFormat_UNKNOWN);

    if (auto* programs = this->m_renderable.getScene ().getBorrowedPrograms ()) {
	const std::string passId = plannedPass.starts_with ("object/")
	    ? std::string (plannedPass)
	    : "object/" + std::to_string (this->m_renderable.getId ()) + "/" + std::string (plannedPass);
	this->m_shader = &programs->plan ().shader (passId);
	if (this->m_shader->getCombos () != combos) {
	    throw std::runtime_error ("texture shader inputs changed after planning for " + passId);
	}
	this->m_programID = programs->take (passId);
    } else {
	const std::string& shaderName = this->m_override.shaderOverride.value_or (this->m_pass.shader);
	this->m_ownedShader = std::make_unique<Render::Shaders::Shader> (
	    this->m_renderable.getAssetLocator (), shaderName, combos, this->m_override.combos,
	    Planning::passTextures (this->m_pass), Planning::overrideTextures (this->m_override),
	    this->m_override.constants
	);
	this->m_shader = this->m_ownedShader.get ();
	this->compileProgram (shaderName);
    }

    ScopeGuard rollback ([this] {
	if (this->m_ownedShader) {
	    glDeleteProgram (this->m_programID);
	}
    });
    this->setupShaderVariables ();
    this->setupUniforms ();
    this->setupAttributes ();
    this->g_Texture0Rotation = glGetUniformLocation (this->m_programID, "g_Texture0Rotation");
    this->g_Texture0Translation = glGetUniformLocation (this->m_programID, "g_Texture0Translation");
    const auto& shaderName = this->m_override.shaderOverride.value_or (this->m_pass.shader);
    if (shaderName == "effects/blend") {
	auto effective = combos;
	for (const auto& [name, value] : m_override.combos) {
	    effective.insert_or_assign (name, value);
	}
	if (effective.contains ("BLENDMODE") && effective.at ("BLENDMODE") == 0
	    && (!effective.contains ("WRITEALPHA") || effective.at ("WRITEALPHA") == 0)) {
	    try {
		const auto& locator = m_renderable.getAssetLocator ();
		// Reviewed standard blend source from Workshop 3002510409, including both shared headers.
		const auto stages = Planning::variantId (
		    locator.vertexShader (shaderName), locator.fragmentShader (shaderName), false
		);
		const auto includes = Planning::variantId (
		    locator.includeShader ("common"), locator.includeShader ("common_blending"), false
		);
		m_knownRgbBlend = Planning::variantId (stages, includes, false)
		    == "sha256:828d356bab025b0de9e2c16ac7b80df4de9bfc3149e229a0d37c08e7446ecb33";
	    } catch (const std::exception&) {
		// A modified shader or unavailable source keeps every video dependency active.
		m_knownRgbBlend = false;
	    }
	}
    }
    rollback.cancel ();
}

void CPass::compileProgram (const std::string& shaderName) {
    const auto [vertex, fragment]
	= Shaders::GLSLContext::get ().toGlsl (this->m_shader->vertex (), this->m_shader->fragment ());

    // compile the shaders
    const GLuint vertexShaderID = compileShader (vertex.c_str (), GL_VERTEX_SHADER);
    ScopeGuard releaseVertex ([vertexShaderID] { glDeleteShader (vertexShaderID); });
    const GLuint fragmentShaderID = compileShader (fragment.c_str (), GL_FRAGMENT_SHADER);
    ScopeGuard releaseFragment ([fragmentShaderID] { glDeleteShader (fragmentShaderID); });
    // create the final program
    this->m_programID = glCreateProgram ();
    ScopeGuard releaseProgram ([this] { glDeleteProgram (this->m_programID); });
    // link the shaders together
    glAttachShader (this->m_programID, vertexShaderID);
    glAttachShader (this->m_programID, fragmentShaderID);
    glLinkProgram (this->m_programID);
    // check that the shader was properly linked
    GLint result = GL_FALSE;
    int infoLogLength = 0;

    glGetProgramiv (this->m_programID, GL_LINK_STATUS, &result);
    glGetProgramiv (this->m_programID, GL_INFO_LOG_LENGTH, &infoLogLength);

    if (infoLogLength > 0) {
	std::string logBuffer (infoLogLength, '\0');
	// get information about the error
	glGetProgramInfoLog (this->m_programID, infoLogLength, nullptr, logBuffer.data ());
	if (result == GL_FALSE) {
	    // shader compilation failed completely, throw an exception
	    sLog.exception (logBuffer.c_str ());
	} else {
	    // some warning was emitted, log the error and keep chuging along
	    sLog.error (logBuffer.c_str ());
	}
    }

#if !NDEBUG
    glObjectLabel (GL_PROGRAM, this->m_programID, -1, shaderName.c_str ());
    glObjectLabel (GL_SHADER, vertexShaderID, -1, (shaderName + ".vert").c_str ());
    glObjectLabel (GL_SHADER, fragmentShaderID, -1, (shaderName + ".frag").c_str ());
#endif /* DEBUG */

    if (result != GL_TRUE) {
	sLog.exception ("Shader program link failed");
    }

    // The program retains the linked executable after the shaders are detached.
    glDetachShader (this->m_programID, vertexShaderID);
    glDetachShader (this->m_programID, fragmentShaderID);

    releaseProgram.cancel ();
}

void CPass::setupAttributes () {
    this->addAttribute ("a_TexCoord", GL_FLOAT, 2, &this->a_TexCoord);
    this->addAttribute ("a_Position", GL_FLOAT, 3, &this->a_Position);
}

void CPass::setupTextureUniforms () {
    // first set default textures extracted from the shader
    // vertex shader doesn't seem to have texture info
    // but for now just set first vertex's textures
    // and then try with fragment's and override any existing
    for (const auto& [index, textureName] : this->m_shader->getVertex ().getTextures ()) {
	try {
	    auto texture = textureName.find ("_rt_") == 0 || textureName.find ("_alias_") == 0
		? this->resolveFBO (textureName)
		: this->getContext ().resolveTexture (textureName);

	    // create chain entry
	    this->m_textures[index] = std::make_shared<TextureChainEntry> (TextureChainEntry {
		.texture = texture,
		.next = nullptr,
	    });
	} catch (std::runtime_error& ex) {
	    sLog.error ("Cannot resolve texture ", textureName, " for fragment shader ", ex.what ());
	}
    }

    for (const auto& [index, textureName] : this->m_shader->getFragment ().getTextures ()) {
	try {
	    auto texture = textureName.find ("_rt_") == 0 || textureName.find ("_alias_") == 0
		? this->resolveFBO (textureName)
		: this->getContext ().resolveTexture (textureName);

	    const auto it = this->m_textures.find (index);
	    const auto chain = std::make_shared<TextureChainEntry> (TextureChainEntry {
		.texture = texture,
		.next = it != this->m_textures.end () ? it->second : nullptr,
	    });

	    this->m_textures[index] = chain;
	} catch (std::runtime_error& ex) {
	    sLog.error ("Cannot resolve texture ", textureName, " for fragment shader ", ex.what ());
	}
    }

    for (const auto& [index, textureName] : this->m_pass.textures) {
	try {
	    auto texture = textureName.find ("_rt_") == 0 || textureName.find ("_alias_") == 0
		? this->resolveFBO (textureName)
		: this->getContext ().resolveTexture (textureName);

	    const auto it = this->m_textures.find (index);
	    const auto chain = std::make_shared<TextureChainEntry> (TextureChainEntry {
		.texture = texture,
		.next = it != this->m_textures.end () ? it->second : nullptr,
	    });

	    this->m_textures[index] = chain;
	} catch (std::runtime_error& ex) {
	    sLog.error ("Cannot resolve texture ", textureName, " for pass ", ex.what ());
	}
    }

    for (const auto& [index, textureName] : this->m_pass.usertextures) {
	try {
	    auto texture = textureName.find ("_rt_") == 0 || textureName.find ("_alias_") == 0
		? this->resolveFBO (textureName)
		: this->getContext ().resolveTexture (textureName);

	    const auto it = this->m_textures.find (index);
	    const auto chain = std::make_shared<TextureChainEntry> (TextureChainEntry {
		.texture = texture,
		.next = it != this->m_textures.end () ? it->second : nullptr,
	    });

	    this->m_textures[index] = chain;
	} catch (std::runtime_error& ex) {
	    sLog.error ("Cannot resolve user texture ", textureName, " for pass ", ex.what ());
	}
    }

    // override any texture
    for (const auto& [index, textureName] : this->m_override.textures) {
	try {
	    auto texture = textureName.find ("_rt_") == 0 || textureName.find ("_alias_") == 0
		? this->resolveFBO (textureName)
		: this->getContext ().resolveTexture (textureName);

	    const auto it = this->m_textures.find (index);
	    const auto chain = std::make_shared<TextureChainEntry> (TextureChainEntry {
		.texture = texture,
		.next = it != this->m_textures.end () ? it->second : nullptr,
	    });

	    this->m_textures[index] = chain;
	} catch (std::runtime_error& ex) {
	    sLog.error ("Cannot resolve texture ", textureName, " for override ", ex.what ());
	}
    }

    for (const auto& [index, textureName] : this->m_override.usertextures) {
	try {
	    auto texture = textureName.find ("_rt_") == 0 || textureName.find ("_alias_") == 0
		? this->resolveFBO (textureName)
		: this->getContext ().resolveTexture (textureName);

	    const auto it = this->m_textures.find (index);
	    const auto chain = std::make_shared<TextureChainEntry> (TextureChainEntry {
		.texture = texture,
		.next = it != this->m_textures.end () ? it->second : nullptr,
	    });

	    this->m_textures[index] = chain;
	} catch (std::runtime_error& ex) {
	    sLog.error ("Cannot resolve user texture ", textureName, " for override ", ex.what ());
	}
    }

    // binds are set last as they're the most important to be set
    for (const auto& [index, bind] : this->m_binds) {
	const auto texture = bind == "previous" ? nullptr : this->resolveFBO (bind);
	const auto it = this->m_textures.find (index);
	const auto chain = std::make_shared<TextureChainEntry> (TextureChainEntry {
	    .texture = texture,
	    .next = it != this->m_textures.end () ? it->second : nullptr,
	});

	this->m_textures[index] = chain;
    }

    // resolve the main texture
    std::shared_ptr<const TextureProvider> texture = this->resolveTexture (this->m_renderable.getTexture (), 0);
    // register all the texture uniforms with correct values
    this->addUniform ("g_Texture0", 0);
    this->addUniform ("g_Texture1", 1);
    this->addUniform ("g_Texture2", 2);
    this->addUniform ("g_Texture3", 3);
    this->addUniform ("g_Texture4", 4);
    this->addUniform ("g_Texture5", 5);
    this->addUniform ("g_Texture6", 6);
    this->addUniform ("g_Texture7", 7);
    this->addUniform ("g_TextureReductionScale", 1.0f);
    this->m_texture0Resolution = *texture->getResolution ();
    this->addUniform ("g_Texture0Resolution", &this->m_texture0Resolution);

    for (const auto& [textureIndex, expectedTexture] : this->m_textures) {
	std::ostringstream namestream;

	namestream << "g_Texture" << textureIndex << "Resolution";

	texture = this->resolveTexture (expectedTexture->texture, textureIndex, texture);
	this->addUniform (namestream.str (), texture->getResolution ());
    }

    this->addUniform ("g_Texture0Resolution", &this->m_texture0Resolution);
}

void CPass::setupUniforms () {
    this->setupTextureUniforms ();

    const auto& renderable = this->m_renderable;
    const auto& scene = this->m_renderable.getScene ();
    const auto& sceneData = this->m_renderable.getScene ().getScene ();
    const auto& recorder = this->m_renderable.getScene ().getAudioContext ().getRecorder ();

    // lighting variables
    this->addUniform ("g_LightAmbientColor", &sceneData.colors.ambient->value->getVec3 ());
    this->addUniform ("g_LightSkylightColor", &sceneData.colors.skylight->value->getVec3 ());
    this->addUniform ("g_Brightness", &renderable.getBrightness ());
    this->addUniform ("g_UserAlpha", &renderable.getUserAlpha ());
    this->addUniform ("g_Alpha", &renderable.getAlpha ());
    this->addUniform ("g_Color", &renderable.getColor ());
    const auto& shader = m_override.shaderOverride.value_or (m_pass.shader);
    if ((shader == "genericimage3" || shader == "genericimage4") && dynamic_cast<const CImage*> (&renderable)) {
	// These built-in image shaders take opacity from the tint instead of g_Alpha.
	this->addUniform ("g_Color4", &m_imageTintWithOpacity.emplace ());
    } else {
	this->addUniform ("g_Color4", &renderable.getColor4 ());
    }
    if (!this->m_uniforms.contains ("g_CompositeColor")) {
	this->addUniform ("g_CompositeColor", &renderable.getCompositeColor ());
    }
    // add some external variables
    const auto& frame = this->getContext ().getFrame ();
    this->addUniform ("g_Time", &frame.time);
    this->addUniform ("g_Frametime", &frame.deltaTime);
    this->addUniform ("g_Daytime", &frame.daytime);
    // add model-view-projection matrix
    this->addUniform ("g_ModelViewProjectionMatrixInverse", &this->m_modelViewProjectionMatrixInverse);
    this->addUniform ("g_ModelViewProjectionMatrix", &this->m_modelViewProjectionMatrix);
    this->addUniform ("g_EffectModelViewProjectionMatrix", &this->m_modelViewProjectionMatrix);
    this->addUniform ("g_ModelMatrix", &this->m_modelMatrix);
    this->addUniform ("g_EffectModelMatrix", &this->m_modelMatrix);
    this->addUniform ("g_NormalModelMatrix", glm::identity<glm::mat3> ());
    this->addUniform ("g_ViewProjectionMatrix", &this->m_viewProjectionMatrix);
    this->addUniform ("g_PointerPosition", scene.getMousePosition ());
    this->addUniform ("g_PointerPositionLast", scene.getMousePositionLast ());
    this->addUniform ("g_EffectTextureProjectionMatrix", glm::mat4 (1.0));
    this->addUniform ("g_EffectTextureProjectionMatrixInverse", glm::mat4 (1.0));
    this->addUniform ("g_TexelSize", glm::vec2 (1.0 / scene.getWidth (), 1.0 / scene.getHeight ()));
    this->addUniform ("g_TexelSizeHalf", glm::vec2 (0.5 / scene.getWidth (), 0.5 / scene.getHeight ()));
    using Audio::Drivers::Recorders::AudioChannel;
    const auto& left = recorder.spectrum (AudioChannel::Left);
    const auto& right = recorder.spectrum (AudioChannel::Right);
    this->addUniform ("g_AudioSpectrum16Left", left.audio16.data (), 16);
    this->addUniform ("g_AudioSpectrum16Right", right.audio16.data (), 16);
    this->addUniform ("g_AudioSpectrum32Left", left.audio32.data (), 32);
    this->addUniform ("g_AudioSpectrum32Right", right.audio32.data (), 32);
    this->addUniform ("g_AudioSpectrum64Left", left.audio64.data (), 64);
    this->addUniform ("g_AudioSpectrum64Right", right.audio64.data (), 64);
}

void CPass::addAttribute (const std::string& name, GLint type, GLint elements, const GLuint* value) {
    const GLint id = floatAttributeLocation (name.c_str ());

    if (id == -1) {
	return;
    }

    this->m_attribs.push_back (std::make_unique<AttribEntry> (id, name, type, elements, value));
}

GLint CPass::floatAttributeLocation (const char* name) const {
    const GLint location = glGetAttribLocation (m_programID, name);
    if (m_ownedShader || location < 0) {
	return location;
    }

    GLint count = 0;
    GLint maxLength = 0;
    glGetProgramiv (m_programID, GL_ACTIVE_ATTRIBUTES, &count);
    glGetProgramiv (m_programID, GL_ACTIVE_ATTRIBUTE_MAX_LENGTH, &maxLength);
    std::vector<char> activeName (std::max (1, maxLength));
    for (GLint i = 0; i < count; ++i) {
	GLint size = 0;
	GLenum type = GL_NONE;
	glGetActiveAttrib (m_programID, i, activeName.size (), nullptr, &size, &type, activeName.data ());
	if (glGetAttribLocation (m_programID, activeName.data ()) != location) {
	    continue;
	}
	const bool floatType
	    = type == GL_FLOAT || type == GL_FLOAT_VEC2 || type == GL_FLOAT_VEC3 || type == GL_FLOAT_VEC4;
	if (floatType && size == 1 && !std::string_view (activeName.data ()).ends_with ("[0]")) {
	    return location;
	}
	break;
    }
    throw std::runtime_error (
	std::string ("prepared program attribute is incompatible with renderer binding: ") + name
    );
}

template <typename T> void CPass::addUniform (const std::string& name, UniformType type, T value) {
    GLint id = glGetUniformLocation (this->m_programID, name.c_str ());

    // parameter not found, can be ignored
    if (id == -1) {
	return;
    }

    auto ownedValue = std::make_shared<T> (value);
    this->m_uniforms.insert_or_assign (
	name, std::make_unique<UniformEntry> (id, name, type, ownedValue.get (), 1, ownedValue)
    );
    this->m_referenceUniforms.erase (name);
}

template <typename T> void CPass::addUniform (const std::string& name, UniformType type, T* value, int count) {
    const GLint id = glGetUniformLocation (this->m_programID, name.c_str ());
    if (id == -1) {
	return;
    }

    this->m_uniforms.insert_or_assign (name, std::make_unique<UniformEntry> (id, name, type, value, count));
    this->m_referenceUniforms.erase (name);
}

template <typename T> void CPass::addUniform (const std::string& name, UniformType type, T** value) {
    const GLint id = glGetUniformLocation (this->m_programID, name.c_str ());
    if (id == -1) {
	return;
    }

    this->m_referenceUniforms.insert_or_assign (
	name, std::make_unique<ReferenceUniformEntry> (id, name, type, reinterpret_cast<const void**> (value))
    );
    this->m_uniforms.erase (name);
}

void CPass::setupShaderVariables () {
    // The source metadata can include declarations from disabled COMBO branches.
    // Use the linked type before choosing defaults or applying material values.
    std::vector<const ShaderVariable*> activeParameters;
    for (const auto* unit : { &m_shader->getVertex (), &m_shader->getFragment () }) {
	for (const auto& variable : unit->getParameters ()) {
	    const auto& name = variable->getName ();
	    const char* uniformName = name.c_str ();
	    GLuint index = GL_INVALID_INDEX;
	    glGetUniformIndices (m_programID, 1, &uniformName, &index);
	    if (index == GL_INVALID_INDEX) {
		continue;
	    }
	    GLint linkedType = GL_NONE;
	    glGetActiveUniformsiv (m_programID, 1, &index, GL_UNIFORM_TYPE, &linkedType);
	    const auto declaredType = shaderVariableType (*variable);
	    if (declaredType != static_cast<GLenum> (linkedType)
		&& !(declaredType == GL_INT && isIntegerUniform (linkedType))) {
		continue;
	    }
	    activeParameters.push_back (variable.get ());
	    if (!m_uniforms.contains (name)) {
		addUniform (variable.get (), variable.get ());
	    }
	}
    }

    for (const auto* constants : { &m_pass.constants, &m_override.constants }) {
	for (const auto& [name, value] : *constants) {
	    const auto match = std::ranges::find (activeParameters, name, &ShaderVariable::getIdentifierName);
	    if (match == activeParameters.end ()) {
		continue;
	    }
	    const auto* variable = *match;
	    addUniform (variable, value->value.get ());
	    if (!m_timelinePass.empty ()) {
		m_timelineUniforms.insert_or_assign (variable->getName (), name);
	    }
	}
    }
}

void CPass::addUniform (const ShaderVariable* value, const DynamicValue* setting) {
    switch (shaderVariableType (*value)) {
	case GL_FLOAT:
	    this->addUniform (value->getName (), &setting->getFloat ());
	    break;
	case GL_INT:
	    this->addUniform (value->getName (), &setting->getInt ());
	    break;
	case GL_FLOAT_VEC2:
	    this->addUniform (value->getName (), &setting->getVec2 ());
	    break;
	case GL_FLOAT_VEC3:
	    this->addUniform (value->getName (), &setting->getVec3 ());
	    break;
	case GL_FLOAT_VEC4:
	    this->addUniform (value->getName (), &setting->getVec4 ());
	    break;
	default:
	    sLog.error ("Cannot convert setting dynamic value  to ", value->getName (), ". Using default value");
    }
}

void CPass::addUniform (const std::string& name, int value) { this->addUniform (name, UniformType::Integer, value); }

void CPass::addUniform (const std::string& name, const int* value, int count) {
    this->addUniform (name, UniformType::Integer, value, count);
}

void CPass::addUniform (const std::string& name, const int** value) {
    this->addUniform (name, UniformType::Integer, value);
}

void CPass::addUniform (const std::string& name, double value) { this->addUniform (name, UniformType::Double, value); }

void CPass::addUniform (const std::string& name, const double* value, int count) {
    this->addUniform (name, UniformType::Double, value, count);
}

void CPass::addUniform (const std::string& name, const double** value) {
    this->addUniform (name, UniformType::Double, value);
}

void CPass::addUniform (const std::string& name, float value) { this->addUniform (name, UniformType::Float, value); }

void CPass::addUniform (const std::string& name, const float* value, int count) {
    this->addUniform (name, UniformType::Float, value, count);
}

void CPass::addUniform (const std::string& name, const float** value) {
    this->addUniform (name, UniformType::Float, value);
}

void CPass::addUniform (const std::string& name, glm::vec2 value) {
    this->addUniform (name, UniformType::Vector2, value);
}

void CPass::addUniform (const std::string& name, const glm::vec2* value) {
    this->addUniform (name, UniformType::Vector2, value, 1);
}

void CPass::addUniform (const std::string& name, const glm::vec2** value) {
    this->addUniform (name, UniformType::Vector2, value, 1);
}

void CPass::addUniform (const std::string& name, glm::vec3 value) {
    this->addUniform (name, UniformType::Vector3, value);
}

void CPass::addUniform (const std::string& name, const glm::vec3* value) {
    this->addUniform (name, UniformType::Vector3, value, 1);
}

void CPass::addUniform (const std::string& name, const glm::vec3** value) {
    this->addUniform (name, UniformType::Vector3, value);
}

void CPass::addUniform (const std::string& name, const glm::vec4 value) {
    this->addUniform (name, UniformType::Vector4, value);
}

void CPass::addUniform (const std::string& name, const glm::vec4* value) {
    this->addUniform (name, UniformType::Vector4, value, 1);
}

void CPass::addUniform (const std::string& name, const glm::vec4** value) {
    this->addUniform (name, UniformType::Vector4, value);
}

void CPass::addUniform (const std::string& name, const glm::mat3& value) {
    this->addUniform (name, UniformType::Matrix3, value);
}

void CPass::addUniform (const std::string& name, const glm::mat3* value) {
    this->addUniform (name, UniformType::Matrix3, value, 1);
}

void CPass::addUniform (const std::string& name, const glm::mat3** value) {
    this->addUniform (name, UniformType::Matrix3, value);
}

void CPass::addUniform (const std::string& name, const glm::mat4 value) {
    this->addUniform (name, UniformType::Matrix4, value);
}

void CPass::addUniform (const std::string& name, const glm::mat4* value) {
    this->addUniform (name, UniformType::Matrix4, value, 1);
}

void CPass::addUniform (const std::string& name, const glm::mat4** value) {
    this->addUniform (name, UniformType::Matrix4, value);
}
