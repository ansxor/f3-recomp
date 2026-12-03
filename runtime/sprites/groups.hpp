#pragma once
#include "f3rt/sprite_group.hpp"
#include "f3rt_sprites_cxx/sprites.h"
#include "sprites/presentation.hpp"
#include <array>
#include <cstdint>
#include <iosfwd>
#include <optional>
#include <span>

namespace f3rt {
class Machine;

class MachineRam {
public:
    explicit MachineRam(std::span<const uint8_t> ram) : m_ram(ram) {}
    std::optional<uint32_t> offset16(uint32_t address) const;
    std::optional<int16_t> read_ram16(uint32_t address) const;

private:
    std::span<const uint8_t> m_ram;
};

// Thin façade over the sprite-group tracker the Rust `Machine` owns. Constructing one installs
// (or replaces) the machine's tracker, exactly like the retired `make_game_sprites` path.
class SpriteGroupTracker {
public:
    SpriteGroupTracker(Machine &machine, const SpriteGroupTable &table, bool full_detail = false);
    SpriteGroupTracker(const SpriteGroupTracker &) = delete;
    SpriteGroupTracker &operator=(const SpriteGroupTracker &) = delete;
    ~SpriteGroupTracker();

    bool groups_active() const;
    std::span<const SpriteGroupSlot> slots() const;
    MachineRam ram() const;
    std::span<const uint8_t> main_rom() const;
    // Opaque Rust handle the enhancement stages reborrow to read sprite groups.
    std::uintptr_t rust_handle() const;

    void enable_commandw_full_detail();

    SpriteGroupSlot current_root(uint64_t key) const;
    void note_write(uint32_t address, unsigned width);
    void count_ambiguity();
    void frame_end();
    void reset();

    void write_summary(std::ostream &out) const;
    void write_report(std::ostream &out) const;

private:
    Machine &m_machine;
    mutable std::array<SpriteGroupSlot, SPRITE_SLOTS> m_slots_cache{};
    bool m_full_detail = false;
};

} // namespace f3rt
