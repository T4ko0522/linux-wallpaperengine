#pragma once

#include "ScenePlan.h"

#include <GL/glew.h>
#include <map>
#include <stdexcept>
#include <string>
#include <utility>

namespace WallpaperEngine::Render::Planning {
// Bindings for one renderer. Event particle instances share their definition’s program.
// GLuints stay owned by the host.
class BorrowedPrograms {
public:
    BorrowedPrograms (ScenePlan& plan, std::map<std::string, GLuint> programs) :
	m_plan (plan), m_remaining (std::move (programs)) {
	for (const auto& id : plan.reusableParticlePasses ()) {
	    m_reusable.emplace (id, take (id));
	}
    }

    [[nodiscard]] ScenePlan& plan () const { return m_plan; }

    GLuint take (const std::string& passId) {
	if (const auto shared = m_reusable.find (passId); shared != m_reusable.end ()) {
	    return shared->second;
	}
	auto found = m_remaining.extract (passId);
	if (found.empty () || found.mapped () == GL_NONE) {
	    throw std::runtime_error ("missing prepared program for " + passId);
	}
	return found.mapped ();
    }

    void validateConsumed () const {
	if (!m_remaining.empty ()) {
	    throw std::runtime_error ("unused prepared program for " + m_remaining.begin ()->first);
	}
    }

private:
    ScenePlan& m_plan;
    std::map<std::string, GLuint> m_remaining;
    std::map<std::string, GLuint> m_reusable;
};
}
