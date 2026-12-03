#include "f3rt/machine.hpp"
#include "renderer/game/video.hpp"
#include "sprites/sprite_system.hpp"
#include "rust/cxx.h"
#include <stdexcept>
#include <utility>

namespace f3rt {
namespace {

rust_machine::VideoConfig rust_video_config(const VideoConfig &video) {
    return {video.rotation,   video.sprite_lag,
            video.visible_y,  video.visible_height,
            video.extend,     video.extended_alt_maps,
            video.full_resolution_alt_maps};
}

rust_machine::RomSet rust_romset(const RomSet &roms) {
    rust_machine::RomSet out{};
    out.name = rust::String(roms.name);
    out.video = rust_video_config(roms.video);
    out.dial = roms.input.dial;
    out.six_button = roms.input.six_button;
    out.sound_bankswitch = roms.sound_bankswitch;
    out.sound_driver_layout = roms.sound_driver_layout;
    const auto copy = [](rust::Vec<uint8_t> &dst, const std::vector<uint8_t> &src) {
        dst.reserve(src.size());
        for (const uint8_t byte : src) dst.push_back(byte);
    };
    copy(out.main, roms.main);
    copy(out.sprites, roms.sprites);
    copy(out.sprites_hi, roms.sprites_hi);
    copy(out.tiles, roms.tiles);
    copy(out.tiles_hi, roms.tiles_hi);
    copy(out.sound, roms.sound);
    copy(out.samples, roms.samples);
    copy(out.factory_eeprom, roms.factory_eeprom);
    return out;
}

rust::Box<rust_machine::Machine> make_inner(const RomSet &roms) {
    try {
        return rust_machine::new_machine(rust_romset(roms));
    } catch (const rust::Error &error) {
        throw std::runtime_error(error.what());
    }
}

extern "C" void inspect_scanout_trampoline(void *userdata, const uint8_t *palette,
                                           size_t palette_len, const uint8_t *graphics,
                                           size_t graphics_len, const uint8_t *control,
                                           size_t control_len, uint32_t *pixels,
                                           size_t pixels_len) noexcept {
    static_cast<Machine *>(userdata)->invoke_inspect_scanout(
        ScanoutFrame{{palette, palette_len},
                     {graphics, graphics_len},
                     {control, control_len},
                     {pixels, pixels_len}});
}

} // namespace

Machine::Machine(RomSet set)
    : m_inner(make_inner(set)),
      roms(std::move(set)),
      graphics_assets(*reinterpret_cast<const rust_video::GraphicsAssets *>(
          m_inner->graphics_assets_addr())) {
    // The Rust machine owns the ROM bytes now; release host vector capacity too.
    std::vector<uint8_t>().swap(roms.main);
    std::vector<uint8_t>().swap(roms.sprites);
    std::vector<uint8_t>().swap(roms.sprites_hi);
    std::vector<uint8_t>().swap(roms.tiles);
    std::vector<uint8_t>().swap(roms.tiles_hi);
    std::vector<uint8_t>().swap(roms.sound);
    std::vector<uint8_t>().swap(roms.samples);
    std::vector<uint8_t>().swap(roms.factory_eeprom);
    for (size_t i = 0; i < m_rom_crcs.size(); ++i) m_rom_crcs[i] = 0;
    const rust::Vec<uint32_t> crcs = m_inner->rom_region_crcs();
    for (size_t i = 0; i < m_rom_crcs.size() && i < crcs.size(); ++i) m_rom_crcs[i] = crcs[i];
    m_inner->set_inspect_scanout(reinterpret_cast<uintptr_t>(&inspect_scanout_trampoline),
                                 reinterpret_cast<uintptr_t>(this));
}

Machine::~Machine() = default;

void Machine::invoke_inspect_scanout(const ScanoutFrame &frame) noexcept {
    if (!inspect_scanout || m_callback_error) return;
    try {
        inspect_scanout(frame);
    } catch (...) {
        m_callback_error = std::current_exception();
    }
}

void Machine::rethrow_callback_error() {
    if (m_callback_error) {
        auto error = std::exchange(m_callback_error, nullptr);
        std::rethrow_exception(error);
    }
    if (game_video) game_video->rethrow_probe_error();
}

f3_cpu &Machine::cpu() { return *reinterpret_cast<f3_cpu *>(m_inner->cpu_addr()); }

const f3_cpu &Machine::cpu() const {
    return *reinterpret_cast<const f3_cpu *>(
        const_cast<rust_machine::Machine &>(*m_inner).cpu_addr());
}

f3_cpu *Machine::cpu_ptr() { return reinterpret_cast<f3_cpu *>(m_inner->cpu_addr()); }

std::span<uint8_t, 0x20000> Machine::ram() {
    const auto s = m_inner->ram_mut();
    return std::span<uint8_t, 0x20000>(s.data(), 0x20000);
}

std::span<const uint8_t, 0x20000> Machine::ram() const {
    const auto s = m_inner->ram();
    return std::span<const uint8_t, 0x20000>(s.data(), 0x20000);
}

std::span<uint8_t, 0x8000> Machine::palette() {
    const auto s = m_inner->palette_mut();
    return std::span<uint8_t, 0x8000>(s.data(), 0x8000);
}

std::span<const uint8_t, 0x8000> Machine::palette() const {
    const auto s = m_inner->palette();
    return std::span<const uint8_t, 0x8000>(s.data(), 0x8000);
}

std::span<uint8_t, 0x40000> Machine::graphics() {
    const auto s = m_inner->graphics_mut();
    return std::span<uint8_t, 0x40000>(s.data(), 0x40000);
}

std::span<const uint8_t, 0x40000> Machine::graphics() const {
    const auto s = m_inner->graphics();
    return std::span<const uint8_t, 0x40000>(s.data(), 0x40000);
}

std::span<uint8_t, 0x20> Machine::control() {
    const auto s = m_inner->control_mut();
    return std::span<uint8_t, 0x20>(s.data(), 0x20);
}

std::span<const uint8_t, 0x20> Machine::control() const {
    const auto s = m_inner->control();
    return std::span<const uint8_t, 0x20>(s.data(), 0x20);
}

std::span<uint8_t, 0x800> Machine::shared() {
    const auto s = m_inner->shared_mut();
    return std::span<uint8_t, 0x800>(s.data(), 0x800);
}

std::span<const uint8_t, 0x800> Machine::shared() const {
    const auto s = m_inner->shared();
    return std::span<const uint8_t, 0x800>(s.data(), 0x800);
}

std::span<uint32_t, 6> Machine::inputs() {
    const auto s = m_inner->inputs_mut();
    return std::span<uint32_t, 6>(s.data(), 6);
}

std::span<const uint32_t, 6> Machine::inputs() const {
    const auto s = m_inner->inputs();
    return std::span<const uint32_t, 6>(s.data(), 6);
}

uint8_t Machine::system_inputs() const { return m_inner->system_inputs(); }
void Machine::set_system_inputs(uint8_t value) { m_inner->set_system_inputs(value); }

std::span<const uint64_t, 4> Machine::coin_count() const {
    const auto s = m_inner->coin_count();
    return std::span<const uint64_t, 4>(s.data(), 4);
}

uint16_t Machine::timer_control() const { return m_inner->timer_control(); }
void Machine::set_timer_control(uint16_t value) { m_inner->set_timer_control(value); }

uint64_t Machine::frame() const { return m_inner->frame(); }
void Machine::set_frame(uint64_t value) { m_inner->set_frame(value); }

uint8_t Machine::pending_irqs() const { return m_inner->pending_irqs(); }
void Machine::set_pending_irqs(uint8_t value) { m_inner->set_pending_irqs(value); }

uint64_t Machine::native_blocks() const { return m_inner->native_blocks(); }

const std::span<const uint32_t> Machine::native_pixels() const {
    auto &inner = const_cast<rust_machine::Machine &>(*m_inner);
    const rust::Slice<const uint32_t> pixels = inner.native_pixels();
    return {pixels.data(), pixels.size()};
}

std::span<const uint8_t> Machine::main_rom() const {
    const rust::Slice<const uint8_t> bytes = m_inner->main_rom();
    return {bytes.data(), bytes.size()};
}

std::span<uint8_t> Machine::main_rom() {
    const rust::Slice<uint8_t> bytes = m_inner->main_rom_mut();
    return {bytes.data(), bytes.size()};
}

std::span<const uint8_t> Machine::sound_rom() const {
    const rust::Slice<const uint8_t> bytes = m_inner->sound_rom();
    return {bytes.data(), bytes.size()};
}

void Machine::reset() {
    m_callback_error = nullptr;
    m_inner->reset();
    if (game_video) game_video->capture_fallback();
}

void Machine::bind_cpu_windows() { m_inner->bind_cpu_windows(); }
void Machine::reset_devices() { m_inner->reset_devices(); }
void Machine::reset_main_cpu() { m_inner->reset_main_cpu(); }

bool Machine::run_frame() {
    bool ok = false;
    try {
        ok = m_inner->run_frame();
    } catch (const rust::Error &error) {
        if (game_video) game_video->mark_snapshot_rust_authoritative();
        rethrow_callback_error();
        throw std::runtime_error(error.what());
    }
    if (game_video) game_video->mark_snapshot_rust_authoritative();
    rethrow_callback_error();
    return ok;
}

int Machine::boundary() {
    const int result = m_inner->boundary();
    if (game_video) game_video->mark_snapshot_rust_authoritative();
    rethrow_callback_error();
    return result;
}

void Machine::idle() { m_inner->idle(); }

int Machine::fallback() {
    try {
        return m_inner->fallback_result();
    } catch (const rust::Error &error) {
        throw std::runtime_error(error.what());
    }
}

uint8_t Machine::read8(uint32_t address) { return m_inner->read8(address); }
uint16_t Machine::read16(uint32_t address) { return m_inner->read16(address); }
uint32_t Machine::read32(uint32_t address) { return m_inner->read32(address); }
void Machine::write8(uint32_t address, uint8_t value) { m_inner->write8(address, value); }
void Machine::write16(uint32_t address, uint16_t value) { m_inner->write16(address, value); }
void Machine::write32(uint32_t address, uint32_t value) { m_inner->write32(address, value); }

void Machine::write_stacked_sr(uint32_t address, uint16_t value) {
    m_inner->write_stacked_sr(address, value);
}

bool Machine::stacked_sr_contains(size_t offset) const {
    return m_inner->stacked_sr_contains(offset);
}

void Machine::load_eeprom(const std::filesystem::path &path) {
    try {
        m_inner->load_eeprom(path.string().c_str());
    } catch (const rust::Error &error) {
        throw std::runtime_error(error.what());
    }
}

void Machine::save_eeprom(const std::filesystem::path &path) const {
    try {
        m_inner->save_eeprom(path.string().c_str());
    } catch (const rust::Error &error) {
        throw std::runtime_error(error.what());
    }
}

void Machine::set_input(unsigned port, uint32_t mask, bool pressed) {
    try {
        m_inner->set_input(port, mask, pressed);
    } catch (const rust::Error &error) {
        throw std::out_of_range(error.what());
    }
}

size_t Machine::state_size() const { return m_inner->state_size(); }

void Machine::save_state(std::span<uint8_t> dst) const {
    if (dst.size() != state_size())
        throw std::invalid_argument("Machine snapshot save size mismatch: expected " +
                                    std::to_string(state_size()) + ", got " +
                                    std::to_string(dst.size()));
    try {
        const_cast<rust_machine::Machine &>(*m_inner).save_state(
            rust::Slice<uint8_t>(dst.data(), dst.size()));
    } catch (const rust::Error &error) {
        throw std::logic_error(error.what());
    }
}

void Machine::load_state(std::span<const uint8_t> src) {
    if (src.size() != state_size())
        throw std::invalid_argument("Machine snapshot load size mismatch: expected " +
                                    std::to_string(state_size()) + ", got " +
                                    std::to_string(src.size()));
    try {
        m_inner->load_state(rust::Slice<const uint8_t>(src.data(), src.size()));
    } catch (const rust::Error &error) {
        throw std::invalid_argument(error.what());
    }
    if (game_video) game_video->mark_snapshot_rust_authoritative();
}

uint32_t Machine::state_crc() const {
    return const_cast<rust_machine::Machine &>(*m_inner).state_crc();
}

void Machine::enable_sprite_writers() { m_inner->enable_sprite_writers(); }

std::span<const uint32_t> Machine::sprite_writers() const {
    const rust::Slice<const uint32_t> writers = m_inner->sprite_writers();
    return {writers.data(), writers.size()};
}

size_t Machine::audio_render(int16_t *interleaved_stereo, size_t max_frames) {
    return m_inner->audio_render(
        rust::Slice<int16_t>(interleaved_stereo, max_frames * 2), max_frames);
}

size_t Machine::audio_render_ready(int16_t *interleaved_stereo, size_t max_frames) {
    return m_inner->audio_render_ready(
        rust::Slice<int16_t>(interleaved_stereo, max_frames * 2), max_frames);
}

uint32_t Machine::audio_sample_rate() const { return m_inner->audio_sample_rate(); }

f3rt_audio_stats Machine::audio_performance_stats() const {
    const rust_machine::AudioStats stats = m_inner->audio_performance_stats();
    return {stats.commands, stats.rendered_frames, stats.voices_started, stats.render_ns,
            stats.voices_active};
}

void Machine::audio_finish_frame() { m_inner->audio_finish_frame(); }
void Machine::audio_set_reset(bool asserted) { m_inner->audio_set_reset(asserted); }

uint64_t Machine::install_video(const VideoConfig &config, uintptr_t enhancements) {
    return m_inner->install_video(rust_video_config(config), enhancements);
}

void Machine::clear_video(uint64_t token) { m_inner->clear_video(token); }
void Machine::reset_video() { m_inner->reset_video(); }

void Machine::render_frame_now() {
    m_inner->render_frame_now();
    if (game_video) game_video->mark_snapshot_rust_authoritative();
    rethrow_callback_error();
}

uintptr_t Machine::game_video_handle() { return m_inner->game_video_addr(); }
void Machine::set_snapshot_target(uintptr_t target) { m_inner->set_snapshot_target(target); }

void Machine::set_video_probe(uintptr_t callback, void *userdata) {
    m_inner->set_video_probe(callback, reinterpret_cast<uintptr_t>(userdata));
}

std::string Machine::last_error() const { return std::string(m_inner->last_error()); }
std::string Machine::take_last_error() { return std::string(m_inner->take_last_error()); }

} // namespace f3rt
