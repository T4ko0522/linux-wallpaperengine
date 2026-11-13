#pragma once
#include <array>
#include <memory>
#include <stdexcept>
#include <string>
extern "C" {
#include <libavutil/mem.h>
#include <libavutil/sha.h>
}
namespace WallpaperEngine::Render::Planning {
// Content ID for stage 1, independent of object order/property snapshot generation.
// The cache additionally needs the selected compiler/toolchain version.
inline std::string variantId (const std::string& vertex, const std::string& fragment, bool roundtrip) {
    const std::unique_ptr<AVSHA, decltype (&av_free)> hash (av_sha_alloc (), av_free);
    if (!hash || av_sha_init (hash.get (), 256) != 0) {
	throw std::runtime_error ("cannot initialize variant digest");
    }
    const std::string domain = roundtrip ? "lwe-source-v1/glsl330-core/roundtrip" : "lwe-source-v1/glsl330-core/fixed";
    for (const auto* part : { &domain, &vertex, &fragment }) {
	std::array<uint8_t, 8> length {};
	for (unsigned i = 0; i < 8; ++i) {
	    length[i] = static_cast<uint8_t> (static_cast<uint64_t> (part->size ()) >> (i * 8));
	}
	av_sha_update (hash.get (), length.data (), length.size ());
	av_sha_update (hash.get (), reinterpret_cast<const uint8_t*> (part->data ()), part->size ());
    }
    std::array<uint8_t, 32> digest {};
    av_sha_final (hash.get (), digest.data ());
    std::string result = "sha256:";
    for (auto byte : digest) {
	result.push_back ("0123456789abcdef"[byte >> 4]);
	result.push_back ("0123456789abcdef"[byte & 15]);
    }
    return result;
}
}
