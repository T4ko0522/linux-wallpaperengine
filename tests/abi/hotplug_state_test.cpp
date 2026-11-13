#include "hotplug_state.h"
#include <cassert>
#include <cstdio>

int main() {
    HotplugState state;
    state.add(1);
    state.remove(1);
    assert(state.take().empty()); // Enumeration is not hotplug.
    state.initialized();
    assert(state.take().empty()); // Initially headless is not a loss.
    state.add(2);
    assert(state.take() == std::vector{HotplugAction::Start});
    state.add(3);
    assert(state.take().empty());
    state.remove(999);
    assert(state.take().empty());
    state.remove(2);
    assert(state.take() == std::vector{HotplugAction::Partial});
    state.remove(3);
    state.add(4); // Both events can arrive in the same dispatch batch.
    assert((state.take() == std::vector{HotplugAction::Stop, HotplugAction::Start}));
    assert(state.take().empty());
    HotplugState connected;
    connected.add(7);
    connected.initialized();
    assert(connected.take() == std::vector{HotplugAction::Start});
    HotplugSequence reverse;
    reverse.observed(HotplugAction::Start, 1);
    reverse.observed(HotplugAction::Stop, 1);
    reverse.observed(HotplugAction::Start, 2);
    reverse.observed(HotplugAction::Partial, 2);
    assert(!reverse.complete()); // A later partial removal cannot validate an earlier loss.
    reverse.observed(HotplugAction::Stop, 2);
    reverse.observed(HotplugAction::Start, 3);
    assert(!reverse.complete()); // Do not salvage an out-of-order run using another cycle.

    HotplugSequence mixed;
    mixed.observed(HotplugAction::Start, 1);
    mixed.observed(HotplugAction::Partial, 1);
    mixed.observed(HotplugAction::Stop, 2);
    mixed.observed(HotplugAction::Start, 3);
    assert(!mixed.complete()); // Partial and last loss must belong to the same generation.

    HotplugSequence valid;
    valid.observed(HotplugAction::Start, 4);
    valid.observed(HotplugAction::Partial, 4);
    valid.observed(HotplugAction::Partial, 4);
    valid.observed(HotplugAction::Stop, 4);
    assert(!valid.complete());
    valid.observed(HotplugAction::Start, 5); // Called only after the new fixture draw succeeds.
    assert(valid.complete());

    HotplugSequence reused;
    reused.observed(HotplugAction::Start, 1);
    reused.observed(HotplugAction::Partial, 1);
    reused.observed(HotplugAction::Stop, 1);
    reused.observed(HotplugAction::Start, 1);
    assert(!reused.complete());
    std::puts("PASS synthetic state transitions (not real hotplug evidence)");
}
