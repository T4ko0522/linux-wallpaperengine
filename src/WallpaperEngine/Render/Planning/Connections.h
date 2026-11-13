#pragma once
#include <cctype>
#include <nlohmann/json.hpp>
#include <stdexcept>
#include <string_view>
namespace WallpaperEngine::Render::Planning {
// Source declarations, not active program reflection. Parse top-level declarations
// without regex recursion; skip comments and directives before recognizing aliases.
inline nlohmann::json declaredConnections (const std::string& vertex, const std::string& fragment) {
    auto result = nlohmann::json::array ();
    for (const auto& [stage, source] :
	 { std::pair { "vertex", std::string_view (vertex) }, std::pair { "fragment", std::string_view (fragment) } }) {
	std::string storage, type;
	bool nameExpected = false;
	int braces = 0, parentheses = 0;
	for (size_t i = 0; i < source.size ();) {
	    const auto c = source[i];
	    if (c == '#' || (c == '/' && i + 1 < source.size () && source[i + 1] == '/')) {
		auto end = source.find ('\n', i);
		i = end == source.npos ? source.size () : end + 1;
		continue;
	    }
	    if (c == '/' && i + 1 < source.size () && source[i + 1] == '*') {
		auto end = source.find ("*/", i + 2);
		i = end == source.npos ? source.size () : end + 2;
		continue;
	    }
	    if (c == '{') {
		++braces;
	    }
	    if (c == '}') {
		--braces;
	    }
	    if (c == '(') {
		++parentheses;
	    }
	    if (c == ')') {
		--parentheses;
	    }
	    if (c == ';' || c == '{' || c == '}') {
		storage.clear ();
		type.clear ();
		nameExpected = false;
	    }
	    if (c == ',' && !storage.empty () && !type.empty ()) {
		nameExpected = true;
	    }
	    if (!std::isalpha (static_cast<unsigned char> (c)) && c != '_') {
		++i;
		continue;
	    }
	    const auto begin = i++;
	    while (i < source.size () && (std::isalnum (static_cast<unsigned char> (source[i])) || source[i] == '_')) {
		++i;
	    }
	    if (i - begin > 1024) {
		throw std::runtime_error ("shader declaration token exceeds 1024 bytes");
	    }
	    if (braces || parentheses) {
		continue;
	    }
	    const auto token = std::string (source.substr (begin, i - begin));
	    if (storage.empty ()) {
		if (token == "uniform" || token == "in" || token == "out") {
		    storage = token;
		} else if (token == "attribute") {
		    storage = "in";
		} else if (token == "varying") {
		    storage = std::string_view (stage) == "vertex" ? "out" : "in";
		}
	    } else if (type.empty ()) {
		if (token != "lowp" && token != "mediump" && token != "highp") {
		    type = token;
		    if (type == "float2") {
			type = "vec2";
		    }
		    if (type == "float3") {
			type = "vec3";
		    }
		    if (type == "float4") {
			type = "vec4";
		    }
		    nameExpected = true;
		}
	    } else if (nameExpected) {
		if (result.size () >= 16384) {
		    throw std::runtime_error ("too many shader declarations");
		}
		result.push_back ({ { "stage", stage }, { "storage", storage }, { "type", type }, { "name", token } });
		nameExpected = false;
	    }
	}
    }
    return result;
}
}
