#include "wallpaperengine/scene.h"
#include <cassert>
#include <cstring>
#include <future>
#include <iostream>
#include <string>
#include <vector>
static lwe_string slice (const char* s) { return { s, std::strlen (s) }; }
static std::string variant (lwe_scene_plan* plan, uint32_t index) {
    size_t required = 0;
    assert (lwe_scene_plan_copy_variant (plan, index, nullptr, 0, &required) == LWE_OK);
    assert (required > 1);
    std::vector<char> data (required);
    assert (lwe_scene_plan_copy_variant (plan, index, data.data (), data.size (), &required) == LWE_OK);
    return data.data ();
}
int main (int argc, char** argv) {
    assert (argc >= 3);
    lwe_scene_plan_options options {};
    options.struct_size = sizeof (options);
    options.abi_version = LWE_SCENE_PLAN_VERSION;
    options.generation = 42;
    options.project_directory = slice (argv[1]);
    options.assets_directory = slice (argv[2]);
    lwe_scene_plan* plan = nullptr;
    assert (lwe_scene_plan_create (&options, &plan) == LWE_OK);
    uint32_t count = 0;
    assert (lwe_scene_plan_count (plan, &count) == LWE_OK && count == 1);
    const auto source = variant (plan, 0);
    assert (source.find ("a_Position") != std::string::npos);
    assert (source.find ("blit") != std::string::npos);
    assert (source.find ("42") != std::string::npos);
    size_t required = 0;
    char small[2] = { 'x', 'x' };
    assert (lwe_scene_plan_copy_variant (plan, 0, small, 2, &required) == LWE_BUFFER_TOO_SMALL);
    assert (small[0] == 'x');
    assert (lwe_scene_plan_copy_variant (plan, count, nullptr, 0, &required) == LWE_INVALID_ARGUMENT);
    assert (lwe_scene_plan_destroy (&plan) == LWE_OK && !plan);
    assert (lwe_scene_plan_destroy (&plan) == LWE_OK);
    std::vector<std::future<std::string>> concurrent;
    for (int i = 0; i < 8; ++i) {
	concurrent.push_back (std::async (std::launch::async, [options] {
	    lwe_scene_plan* local = nullptr;
	    assert (lwe_scene_plan_create (&options, &local) == LWE_OK);
	    auto result = variant (local, 0);
	    assert (lwe_scene_plan_destroy (&local) == LWE_OK);
	    return result;
	}));
    }
    for (auto& result : concurrent) {
	assert (result.get () == source);
    }
    options.abi_version = 999;
    assert (lwe_scene_plan_create (&options, &plan) == LWE_UNSUPPORTED_VERSION && !plan);
    options.abi_version = LWE_SCENE_PLAN_VERSION;
    options.property_count = 4097;
    assert (lwe_scene_plan_create (&options, &plan) == LWE_INVALID_ARGUMENT && !plan);
    options.property_count = 0;
    options.project_directory = slice ("/missing-scene-plan-fixture");
    assert (lwe_scene_plan_create (&options, &plan) == LWE_FAILED && !plan);
    std::cout << "CPU plan: no GL, bounded copy, deterministic concurrent plans, release passed\n";
}
