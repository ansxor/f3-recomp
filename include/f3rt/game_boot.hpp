#pragma once
#include "f3rt/cpu_abi.h"
#include <cstdint>
#include <span>
namespace f3rt {
struct GameBoot {
    // True at a frame boundary once power-on self-test and boot waits are over. `ram` is main RAM.
    bool (*complete)(const f3_cpu &cpu, std::span<const uint8_t> ram);
    // Fail-safe: turbo stops after this many frames even if complete never fires.
    uint32_t frame_limit;
};
const GameBoot *game_boot(); // nullptr when the game provides none
} // namespace f3rt
