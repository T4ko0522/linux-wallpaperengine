#pragma once
#include <cstdint>
#include <set>
#include <utility>
#include <vector>

enum class HotplugAction { Start, Partial, Stop };

// Registry callbacks only collect transitions. The host drains them after dispatch.
class HotplugState {
    std::set<uint32_t> outputs;
    std::vector<HotplugAction> pending;
    bool ready = false;
public:
    void add(uint32_t id) {
        const bool empty = outputs.empty();
        if (outputs.insert(id).second && ready && empty) pending.push_back(HotplugAction::Start);
    }
    void remove(uint32_t id) {
        if (outputs.erase(id) && ready)
            pending.push_back(outputs.empty() ? HotplugAction::Stop : HotplugAction::Partial);
    }
    void initialized() {
        if (ready) return;
        ready = true;
        if (!outputs.empty()) pending.push_back(HotplugAction::Start);
    }
    size_t count() const { return outputs.size(); }
    std::vector<HotplugAction> take() { return std::exchange(pending, {}); }
};

// Records only operations that have completed successfully in the host.
class HotplugSequence {
    enum class Phase { Initial, Running, Partial, Lost, Complete, Invalid };
    Phase phase = Phase::Initial;
    uint64_t generation = 0;
public:
    void observed(HotplugAction action, uint64_t current) {
        if (phase == Phase::Complete || phase == Phase::Invalid) return;
        if (action == HotplugAction::Start && phase == Phase::Initial && current != 0) {
            generation = current;
            phase = Phase::Running;
        } else if (action == HotplugAction::Partial && current == generation &&
                   (phase == Phase::Running || phase == Phase::Partial)) {
            phase = Phase::Partial;
        } else if (action == HotplugAction::Stop && current == generation && phase == Phase::Partial) {
            phase = Phase::Lost;
        } else if (action == HotplugAction::Start && phase == Phase::Lost &&
                   current > generation && current - generation == 1) {
            phase = Phase::Complete;
        } else {
            phase = Phase::Invalid;
        }
    }
    bool complete() const { return phase == Phase::Complete; }
    bool invalid() const { return phase == Phase::Invalid; }
};
