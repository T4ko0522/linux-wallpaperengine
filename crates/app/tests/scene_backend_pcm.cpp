// SDL boundary observer for the opt-in real Scene backend probe. No fake PCM:
// delegate to the disk device and record the native callback's float output.
#include <SDL.h>
#include <algorithm>
#include <atomic>
#include <cmath>
#include <cstdio>
#include <dlfcn.h>
#include <cstdint>
#include <time.h>
#include "wallpaperengine/scene.h"

namespace {
struct Record {
    struct Sample { double at; double setter; float gain; float peak; } samples[256];
    unsigned sample_count = 0;
    SDL_AudioCallback callback = nullptr;
    void* userdata = nullptr;
    std::atomic<unsigned> device {0}, sequence {0}, calls {0}, silent {0}, middle {0}, full {0}, violations {0};
    std::atomic<float> gain {0}, fullPeak {0};
    std::atomic<double> setter {0};
    void* scene = nullptr;
};
Record records[16];
std::atomic<unsigned> count {0};
double now() { timespec t; clock_gettime(CLOCK_MONOTONIC,&t); return t.tv_sec+t.tv_nsec*1e-9; }
void callback(void* data, Uint8* bytes, int length) {
    auto& record = *static_cast<Record*>(data);
    const auto before = record.sequence.load();
    const float gain = record.gain.load();
    record.callback(record.userdata, bytes, length);
    float peak = 0;
    for(int i=0; i<length/4; ++i) peak = std::max(peak, std::abs(reinterpret_cast<float*>(bytes)[i]));
    ++record.calls;
    if ((before&1) || before!=record.sequence.load()) return;
    if(record.sample_count<256) record.samples[record.sample_count++]={now(),record.setter.load(),gain,peak};
    if (gain==0) { ++record.silent; if(peak!=0) ++record.violations; }
    else if(gain==1) { if(peak>0) { ++record.full; record.fullPeak=peak; } }
    else if(peak>0) { ++record.middle; }
}
}
extern "C" SDL_AudioDeviceID SDL_OpenAudioDevice(const char* name,int capture,const SDL_AudioSpec* desired,SDL_AudioSpec* obtained,int changes) {
    static auto open=reinterpret_cast<decltype(&SDL_OpenAudioDevice)>(dlsym(RTLD_NEXT,"SDL_OpenAudioDevice"));
    const auto index=count.fetch_add(1);
    if(index>=16) { SDL_SetError("PCM probe capacity"); return 0; }
    auto& record=records[index]; record.callback=desired->callback; record.userdata=desired->userdata;
    auto spec=*desired; spec.callback=callback; spec.userdata=&record;
    record.device=open(name,capture,&spec,obtained,changes); return record.device.load();
}
extern "C" void SDL_CloseAudioDevice(SDL_AudioDeviceID device) {
    static auto close=reinterpret_cast<decltype(&SDL_CloseAudioDevice)>(dlsym(RTLD_NEXT,"SDL_CloseAudioDevice"));
    close(device);
    for(unsigned i=0;i<count&&i<16;++i) if(records[i].device==device) records[i].device=0;
}
extern "C" lwe_status lwe_scene_set_audio_gain(lwe_scene* scene,uint64_t generation,float gain,uint32_t muted) {
    static auto setter=reinterpret_cast<decltype(&lwe_scene_set_audio_gain)>(dlsym(RTLD_NEXT,"lwe_scene_set_audio_gain"));
    Record* record=nullptr;
    for(unsigned i=0;i<count&&i<16;++i) if(records[i].scene==scene&&records[i].device!=0) record=&records[i];
    if(!record) for(unsigned i=count;i>0;--i) if(i<=16&&!records[i-1].scene&&records[i-1].device!=0) {record=&records[i-1];record->scene=scene;break;}
    if(record) ++record->sequence;
    auto result=setter(scene,generation,gain,muted);
    if(record) {if(result==LWE_OK) {record->gain=muted?0:gain; record->setter=now();} ++record->sequence;}
    return result;
}
extern "C" unsigned backend_pcm_report() {
    unsigned violations=0,middle=0,full=0,silent=0,live=0;
    for(unsigned i=0;i<count&&i<16;++i) { auto& r=records[i];
        violations+=r.violations; middle+=r.middle; full+=r.full; silent+=r.silent; live+=(r.device!=0);
        if(r.full==0) ++violations;
        if(r.device==0 && r.fullPeak>0) for(unsigned n=0;n<r.sample_count;++n) {
            auto sample=r.samples[n];
            if(sample.gain>0 && std::abs(sample.peak/r.fullPeak.load()-sample.gain)>0.001f) ++violations;
        }
        std::printf("pcm scene=%u callbacks=%u silent=%u middle=%u full=%u peak=%f violations=%u live=%u\n",i,r.calls.load(),r.silent.load(),r.middle.load(),r.full.load(),r.fullPeak.load(),r.violations.load(),r.device.load());
        if(r.device==0) for(unsigned n=0;n<r.sample_count;++n) { auto s=r.samples[n]; std::printf("pcm_sample scene=%u at=%.9f setter=%.9f gain=%.6f peak=%.9f\n",i,s.at,s.setter,s.gain,s.peak); }
    }
    return violations || live || !middle || !full || !silent ? 1 : 0;
}
