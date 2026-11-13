#include "wallpaperengine/scene.h"
#include <GL/gl.h>
#include <dlfcn.h>
#include <cstdint>
#include <vector>
#include <algorithm>

namespace {
struct Scene { lwe_scene* pointer; uint64_t generation; int64_t initial_ms, last_ms; float initial_day, last_day, elapsed; };
std::vector<Scene> scenes;
uint64_t fail_generation=0;
unsigned injections=0;
uint64_t destroy_generation=0;
unsigned destroy_injections=0;
}
extern "C" lwe_status lwe_scene_attach(lwe_scene_plan** plan,const lwe_scene_attach_options* options,lwe_scene** out) {
    static auto attach=reinterpret_cast<decltype(&lwe_scene_attach)>(dlsym(RTLD_NEXT,"lwe_scene_attach"));
    auto result=attach(plan,options,out);
    if(result==LWE_OK) scenes.push_back({*out,options->scene.generation,options->scene.unix_time_ms,options->scene.unix_time_ms,options->scene.initial_daytime,options->scene.initial_daytime,0});
    return result;
}
extern "C" lwe_status lwe_scene_update_frame(lwe_scene* scene,const lwe_scene_update* update) {
    static auto call=reinterpret_cast<decltype(&lwe_scene_update_frame)>(dlsym(RTLD_NEXT,"lwe_scene_update_frame"));
    auto result=call(scene,update);
    if(result==LWE_OK) for(auto& s:scenes) if(s.pointer==scene) {s.last_ms=update->unix_time_ms;s.last_day=update->daytime;s.elapsed=update->time;}
    return result;
}
extern "C" lwe_status lwe_scene_render(lwe_scene* scene,const lwe_scene_target* target) {
    static auto render=reinterpret_cast<decltype(&lwe_scene_render)>(dlsym(RTLD_NEXT,"lwe_scene_render"));
    auto result=render(scene,target);
    for(auto& s:scenes) if(s.pointer==scene && s.generation==fail_generation) {
        glEnable(0xFFFFFFFF); glLineWidth(-1); ++injections; fail_generation=0;
    }
    return result;
}
extern "C" void backend_gl_fail(uint64_t generation) { fail_generation=generation; }
extern "C" lwe_status lwe_scene_destroy(lwe_scene** scene) {
    static auto destroy=reinterpret_cast<decltype(&lwe_scene_destroy)>(dlsym(RTLD_NEXT,"lwe_scene_destroy"));
    auto* pointer=scene?*scene:nullptr;
    bool inject=false;
    for(auto& s:scenes) if(s.pointer==pointer&&s.generation==destroy_generation) inject=true;
    auto result=destroy(scene);
    if(result==LWE_OK) {
        std::erase_if(scenes,[pointer](const Scene& s){return s.pointer==pointer;});
        if(inject) {glEnable(0xFFFFFFFF);glLineWidth(-1);++destroy_injections;destroy_generation=0;}
    }
    return result;
}
extern "C" void backend_destroy_gl_fail(uint64_t generation) { destroy_generation=generation; }
extern "C" unsigned backend_destroy_gl_injections() { return destroy_injections; }
extern "C" unsigned backend_gl_injections() { return injections; }
extern "C" unsigned backend_clock_check(uint64_t generation,int64_t ms,float day,int initial) {
    for(auto& s:scenes) if(s.generation==generation) return initial ? (s.initial_ms!=ms || s.initial_day!=day) : (s.last_ms!=ms || s.last_day!=day || s.elapsed<=0);
    return 1;
}
