#pragma once
#include "f3rt/abi/audio.h"
#include "f3rt/cpu_abi.h"
#include "f3rt/memory_map.hpp"
#include "f3rt/rom.hpp"
#include "f3rt/renderer/graphics_assets.hpp"
#include "f3rt_machine_cxx/machine.h"
#include <array>
#include <cstdint>
#include <exception>
#include <filesystem>
#include <functional>
#include <memory>
#include <span>
#include <string>

namespace f3rt {
class GameVideo;
class SpriteSystem;

// Explicit, non-aliasing scanout view passed to `Machine::inspect_scanout` at VBSTART.
struct ScanoutFrame {
    std::span<const uint8_t> palette;
    std::span<const uint8_t> graphics;
    std::span<const uint8_t> control;
    std::span<uint32_t> pixels;
};

// Thin façade over the Rust `rust_machine::Machine`. Storage views are derived freshly per call
// from `m_inner` rather than retained across Rust borrows, and every method forwards.
class Machine {
public:
    // Device time is counted in 16 MHz main-clock ticks. It advances only at
    // device events (vblank, IRQ3), never per CPU instruction: the main CPU is
    // modelled as infinitely fast and runs until it waits for an interrupt.
    static constexpr uint32_t MAIN_CLOCK = 16000000;
    static constexpr uint32_t PIXEL_CLOCK = 6671500;
    static constexpr uint32_t FRAME_PIXELS = 432 * 262;
    static constexpr uint64_t IRQ3_DELAY = 10000; // MAME's level 3 delay after vblank.
    // Instructions the CPU may run between device events before the scheduler
    // forces the next one anyway: the backstop for wait loops recomp/idle.py
    // does not recognise, and for code that never waits. A burst of real work
    // must finish inside one slice, because an event landing mid-burst can split
    // work that hardware timing keeps whole: landmakrj's vblank task drops the
    // EEPROM chip select, and its write-then-verify burst runs ~150k steps once
    // programming is instant. An unrecognised wait loop (commandw's attract loop)
    // spins the whole slice every frame, ~1 ms of host time at this size.
    static constexpr uint64_t SLICE_STEPS = 200000;
    explicit Machine(RomSet roms);
    ~Machine();
    Machine(const Machine &) = delete;
    Machine &operator=(const Machine &) = delete;

private:
    rust::Box<rust_machine::Machine> m_inner;
    std::array<uint32_t, 7> m_rom_crcs{};
    std::exception_ptr m_callback_error;

    void rethrow_callback_error();

public:
    // Scoped storage views derived from `m_inner` (must not be retained across Rust calls).
    f3_cpu &cpu();
    const f3_cpu &cpu() const;
    f3_cpu *cpu_ptr();
    std::span<uint8_t, 0x20000> ram();
    std::span<const uint8_t, 0x20000> ram() const;
    std::span<uint8_t, 0x8000> palette();
    std::span<const uint8_t, 0x8000> palette() const;
    std::span<uint8_t, 0x40000> graphics();
    std::span<const uint8_t, 0x40000> graphics() const;
    std::span<uint8_t, 0x20> control();
    std::span<const uint8_t, 0x20> control() const;
    std::span<uint8_t, 0x800> shared();
    std::span<const uint8_t, 0x800> shared() const;
    std::span<uint32_t, 6> inputs();
    std::span<const uint32_t, 6> inputs() const;
    uint8_t system_inputs() const;
    void set_system_inputs(uint8_t value);
    std::span<const uint64_t, 4> coin_count() const;
    uint16_t timer_control() const;
    void set_timer_control(uint16_t value);
    uint64_t frame() const;
    void set_frame(uint64_t value);
    uint8_t pending_irqs() const;
    void set_pending_irqs(uint8_t value);
    uint64_t native_blocks() const;

    // Observing native scanout materializes a retained GPU-presented frame.
    const std::span<const uint32_t> native_pixels() const;
    const std::array<uint32_t, 7> &rom_region_crcs() const { return m_rom_crcs; }
    // Immutable ROM bytes, owned by the Rust machine after construction.
    std::span<const uint8_t> main_rom() const;
    std::span<uint8_t> main_rom();
    std::span<const uint8_t> sound_rom() const;
    RomSet roms;
    GraphicsAssets graphics_assets;
    // Tool-only scanout at VBSTART, when no GameVideo is installed.
    std::function<void(const ScanoutFrame &)> inspect_scanout;
    // Render-only sprite group and behaviour tracking; null = feature off. Never serialized.
    std::unique_ptr<SpriteSystem> sprites;
    std::unique_ptr<GameVideo> game_video;

    rust_machine::Machine &inner() { return *m_inner; }
    void invoke_inspect_scanout(const ScanoutFrame &frame) noexcept;

    void reset();
    void bind_cpu_windows();
    void reset_devices();
    void reset_main_cpu();
    bool run_frame();
    int boundary();
    // An idle loop is waiting for an interrupt: end the slice at the next boundary.
    void idle();
    int fallback();
    uint8_t read8(uint32_t address);
    uint16_t read16(uint32_t address);
    uint32_t read32(uint32_t address);
    void write8(uint32_t address, uint8_t value);
    void write16(uint32_t address, uint16_t value);
    void write32(uint32_t address, uint32_t value);
    void write_stacked_sr(uint32_t address, uint16_t value);
    bool stacked_sr_contains(size_t offset) const;
    void load_eeprom(const std::filesystem::path &path);
    void save_eeprom(const std::filesystem::path &path) const;
    void set_input(unsigned port, uint32_t mask, bool pressed);
    size_t state_size() const;
    void save_state(std::span<uint8_t> dst) const;
    void load_state(std::span<const uint8_t> src);
    uint32_t state_crc() const;

    // Host-only per-slot writer attribution (one PC per 16-byte sprite RAM entry); never serialized.
    void enable_sprite_writers();
    std::span<const uint32_t> sprite_writers() const;

    // Owned audio board forwarding (replaces the process-wide `f3rt_audio_*` singleton).
    size_t audio_render(int16_t *interleaved_stereo, size_t max_frames);
    size_t audio_render_ready(int16_t *interleaved_stereo, size_t max_frames);
    uint32_t audio_sample_rate() const;
    f3rt_audio_stats audio_performance_stats() const;
    void audio_finish_frame();
    void audio_set_reset(bool asserted);

    // Host glue for the `GameVideo` façade; the Rust machine owns the video itself.
    uint64_t install_video(const VideoConfig &config, uintptr_t enhancements);
    void clear_video(uint64_t token);
    void reset_video();
    void render_frame_now();
    uintptr_t game_video_handle();
    void set_snapshot_target(uintptr_t target);
    void set_video_probe(uintptr_t callback, void *userdata);

    // First failure recorded by a C-ABI entry point, cleared by reset()/run_frame().
    std::string last_error() const;
    std::string take_last_error();
};
} // namespace f3rt
