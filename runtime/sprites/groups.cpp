#include "sprites/groups.hpp"
#include "f3rt/machine.hpp"
#include "rust/cxx.h"
#include <ostream>
#include <vector>

namespace f3rt {
namespace {

std::vector<rust_machine::SpriteGroupWrite> rust_writes(const SpriteGroupTable &table) {
    std::vector<rust_machine::SpriteGroupWrite> writes;
    writes.reserve(table.writes.size());
    for (const auto &w : table.writes)
        writes.push_back(rust_machine::SpriteGroupWrite{w.pc,   w.base,   w.lane, w.group_class,
                                                        w.shift, w.x_offset, w.y_offset});
    return writes;
}

std::vector<rust_machine::SpriteGroupReset> rust_resets(const SpriteGroupTable &table) {
    std::vector<rust_machine::SpriteGroupReset> resets;
    resets.reserve(table.resets.size());
    for (const auto &r : table.resets)
        resets.push_back(rust_machine::SpriteGroupReset{r.pc, r.base, r.pad, r.offset});
    return resets;
}

} // namespace

SpriteGroupTracker::SpriteGroupTracker(Machine &machine, const SpriteGroupTable &table,
                                       bool full_detail)
    : m_machine(machine) {
    const auto writes = rust_writes(table);
    const auto resets = rust_resets(table);
    m_token = m_machine.inner().install_sprite_tracker(
        rust::Slice<const rust_machine::SpriteGroupWrite>(writes.data(), writes.size()),
        rust::Slice<const rust_machine::SpriteGroupReset>(resets.data(), resets.size()),
        full_detail);
}

SpriteGroupTracker::~SpriteGroupTracker() {
    m_machine.inner().clear_sprite_tracker(m_token);
}

std::optional<uint32_t> MachineRam::offset16(uint32_t address) const {
    const uint32_t a = address & 0xffffff;
    if (a - RAM_BASE >= RAM_END - RAM_BASE) return std::nullopt;
    const uint32_t offset = a & RAM_MIRROR_MASK;
    if (offset + 2 > m_ram.size()) return std::nullopt;
    return offset;
}

std::optional<int16_t> MachineRam::read_ram16(uint32_t address) const {
    const auto offset = offset16(address);
    if (!offset) return std::nullopt;
    return int16_t(uint16_t(m_ram[*offset]) << 8 | m_ram[*offset + 1]);
}

MachineRam SpriteGroupTracker::ram() const { return MachineRam(m_machine.ram()); }

std::span<const uint8_t> SpriteGroupTracker::main_rom() const { return m_machine.main_rom(); }

bool SpriteGroupTracker::groups_active() const {
    return m_machine.inner().sprite_groups_active();
}

std::span<const SpriteGroupSlot> SpriteGroupTracker::slots() const {
    m_machine.inner().sprite_slots(
        rust::Slice<rust_machine::SpriteGroupSlot>(m_slots_cache.data(), m_slots_cache.size()));
    return m_slots_cache;
}

SpriteGroupSlot SpriteGroupTracker::current_root(uint64_t key) const {
    return m_machine.inner().sprite_current_root(key);
}

std::uintptr_t SpriteGroupTracker::rust_handle() const {
    return m_machine.inner().sprite_tracker_addr();
}

void SpriteGroupTracker::enable_commandw_full_detail() {
    m_machine.inner().sprite_enable_commandw_full_detail();
}

void SpriteGroupTracker::count_ambiguity() { m_machine.inner().sprite_count_ambiguity(); }

void SpriteGroupTracker::frame_end() { m_machine.inner().sprite_frame_end(); }

void SpriteGroupTracker::reset() { m_machine.inner().sprite_reset(); }

void SpriteGroupTracker::write_summary(std::ostream &out) const {
    out << m_machine.inner().sprite_summary();
}

void SpriteGroupTracker::write_report(std::ostream &out) const {
    out << m_machine.inner().sprite_report();
}

} // namespace f3rt
