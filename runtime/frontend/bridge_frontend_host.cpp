#include "f3rt_frontend_cxx/frontend.h"

#include "f3rt/game_boot.hpp"
#include "f3rt/renderer/graphics_assets.hpp"
#include "f3rt/rom.hpp"
#include "f3rt/video.hpp"
#include "debug/profile.hpp"
#include "sprites/enhancements.hpp"
#include "sprites/sprite_system.hpp"

#include <filesystem>
#include <sstream>
#include <span>
#include <string>
#include <string_view>
#include <utility>
#include <vector>

namespace f3rt::rust_frontend {
namespace {

std::string text(rust::Str value) { return std::string(value.data(), value.size()); }

std::string text(const rust::String &value) {
    return std::string(value.data(), value.size());
}

std::filesystem::path path(rust::Str value) { return std::filesystem::path(text(value)); }

template <typename T> std::span<const T> view(rust::Slice<const T> slice) {
    return {slice.data(), slice.size()};
}

template <typename T> std::span<T> mut_view(rust::Slice<T> slice) {
    return {slice.data(), slice.size()};
}

f3rt::EnhancementSet enhancements(rust::Slice<const rust::String> overrides) {
    f3rt::EnhancementSet set;
    for (const rust::String &override_setting : overrides) {
        const std::string setting = text(override_setting);
        set.override_setting(std::string_view(setting.data(), setting.size()));
    }
    return set;
}

std::vector<std::uint32_t> vector(rust::Slice<const std::uint32_t> slice) {
    return {slice.begin(), slice.end()};
}

template <typename T> rust::Vec<T> to_vec(const std::vector<T> &values) {
    rust::Vec<T> out;
    out.reserve(values.size());
    for (const T &value : values) out.push_back(value);
    return out;
}

} // namespace

FrontendHost::FrontendHost() = default;
FrontendHost::~FrontendHost() = default;

rust::String FrontendHost::default_set_value() const { return default_set; }
rust::String FrontendHost::default_rom_dir_value() const { return default_rom_dir; }
rust::String FrontendHost::build_identity_value() const { return build_identity; }

rust::String FrontendHost::list_enhancements() const {
    const f3rt::EnhancementSet set;
    std::ostringstream out;
    set.list(out);
    return rust::String(out.str());
}

FrontendRomSet FrontendHost::load_roms(rust::Str rom_dir, rust::Str set) const {
    const std::string name = text(set);
    if (require_default_set && name != text(default_set)) {
        throw std::runtime_error("This generated executable requires " + text(default_set));
    }
    const f3rt::RomSet roms = f3rt::RomSet::load(path(rom_dir), name);
    FrontendRomSet out;
    out.name = roms.name;
    out.video.rotation = roms.video.rotation;
    out.video.sprite_lag = roms.video.sprite_lag;
    out.video.visible_y = roms.video.visible_y;
    out.video.visible_height = roms.video.visible_height;
    out.video.extend = roms.video.extend;
    out.video.extended_alt_maps = roms.video.extended_alt_maps;
    out.video.full_resolution_alt_maps = roms.video.full_resolution_alt_maps;
    out.pref_dir = roms.pref_dir;
    out.dial = roms.input.dial;
    out.six_button = roms.input.six_button;
    out.sound_bankswitch = roms.sound_bankswitch;
    out.sound_driver_layout = static_cast<std::uint8_t>(roms.sound_driver_layout);
    out.main = to_vec(roms.main);
    out.sprites = to_vec(roms.sprites);
    out.sprites_hi = to_vec(roms.sprites_hi);
    out.tiles = to_vec(roms.tiles);
    out.tiles_hi = to_vec(roms.tiles_hi);
    out.sound = to_vec(roms.sound);
    out.samples = to_vec(roms.samples);
    out.factory_eeprom = to_vec(roms.factory_eeprom);
    return out;
}

bool FrontendHost::register_generated(std::size_t cpu_addr) const {
    if (register_generated_fn == nullptr) {
        throw std::runtime_error("This binary was built without F3_GENERATED_DIR");
    }
    return register_generated_fn(reinterpret_cast<f3_cpu *>(cpu_addr));
}

std::size_t FrontendHost::make_render_enhancements(rust::Slice<const rust::String> overrides,
                                                   bool gpu_backend) const {
    const f3rt::EnhancementSet set = enhancements(overrides);
    const f3rt::VideoBackend backend =
        gpu_backend ? f3rt::VideoBackend::Gpu : f3rt::VideoBackend::Cpu;
    return rust_video::release_render_enhancements(set.render(backend));
}

bool FrontendHost::sprite_groups_full_detail(rust::Slice<const rust::String> overrides,
                                             bool) const {
    const f3rt::EnhancementSet set = enhancements(overrides);
    return set.enabled("full-detail", f3rt::VideoBackend::Cpu) ||
           set.enabled("full-detail", f3rt::VideoBackend::Gpu);
}

rust::Vec<SpriteGroupWrite> FrontendHost::sprite_group_writes() const {
    rust::Vec<SpriteGroupWrite> out;
    for (const f3rt::SpriteGroupWrite &write : f3rt::SpriteSystem::game_table().writes) {
        SpriteGroupWrite entry{};
        entry.pc = write.pc;
        entry.base = write.base;
        entry.lane = write.lane;
        entry.group_class = write.group_class;
        entry.shift = write.shift;
        entry.x_offset = write.x_offset;
        entry.y_offset = write.y_offset;
        out.push_back(entry);
    }
    return out;
}

rust::Vec<SpriteGroupReset> FrontendHost::sprite_group_resets() const {
    rust::Vec<SpriteGroupReset> out;
    for (const f3rt::SpriteGroupReset &reset : f3rt::SpriteSystem::game_table().resets) {
        SpriteGroupReset entry{};
        entry.pc = reset.pc;
        entry.base = reset.base;
        entry.pad = reset.pad;
        entry.offset = reset.offset;
        out.push_back(entry);
    }
    return out;
}

bool FrontendHost::has_game_boot() const { return f3rt::game_boot() != nullptr; }

std::uint32_t FrontendHost::game_boot_frame_limit() const {
    const f3rt::GameBoot *boot = f3rt::game_boot();
    return boot ? boot->frame_limit : 0;
}

bool FrontendHost::game_boot_complete(std::size_t cpu_addr,
                                      rust::Slice<const std::uint8_t> ram) const {
    const f3rt::GameBoot *boot = f3rt::game_boot();
    if (boot == nullptr) return false;
    return boot->complete(*reinterpret_cast<const f3_cpu *>(cpu_addr), view(ram));
}

void FrontendHost::profile_configure(rust::Slice<const std::uint8_t> main_rom,
                                     rust::Slice<const std::uint8_t> sound_rom,
                                     rust::Str profile_out, rust::Str watch_log,
                                     rust::Slice<const std::uint32_t> watch_entries,
                                     rust::Str indirect_log) {
    profile = std::make_unique<f3rt::BlockProfileSession>(view(main_rom), view(sound_rom),
                                                         path(profile_out));
    if (!text(watch_log).empty()) {
        entry_watch =
            std::make_unique<f3rt::EntryWatch>(path(watch_log), *profile, vector(watch_entries));
    }
    if (!text(indirect_log).empty()) {
        indirect_watch = std::make_unique<f3rt::IndirectWatch>(path(indirect_log), *profile);
    }
}

void FrontendHost::profile_tick() {
    if (profile) profile->tick();
}

void FrontendHost::profile_frame(std::uint64_t frame) {
    if (entry_watch) entry_watch->frame(frame);
}

void FrontendHost::profile_flush() {
    if (profile) profile->flush();
}

bool FrontendHost::oracle_init(rust::Slice<const std::uint8_t> sprites,
                               rust::Slice<const std::uint8_t> sprites_hi,
                               rust::Slice<const std::uint8_t> tiles,
                               rust::Slice<const std::uint8_t> tiles_hi,
                               const VideoConfig &video) {
    auto assets = std::make_unique<f3rt::GraphicsAssets>();
    if (!assets->load_roms(view(sprites), view(sprites_hi), view(tiles), view(tiles_hi))) {
        return false;
    }
    f3rt::VideoConfig config;
    config.rotation = video.rotation;
    config.sprite_lag = video.sprite_lag;
    config.visible_y = video.visible_y;
    config.visible_height = video.visible_height;
    config.extend = video.extend;
    config.extended_alt_maps = video.extended_alt_maps;
    config.full_resolution_alt_maps = video.full_resolution_alt_maps;
    auto oracle = std::make_unique<f3rt::Video>(*assets, config);
    oracle->enable_scene_inspection();
    oracle_assets = std::move(assets);
    oracle_video = std::move(oracle);
    return true;
}

void FrontendHost::oracle_reset() {
    if (oracle_video) oracle_video->reset();
}

void FrontendHost::oracle_step(rust::Slice<const std::uint8_t> palette,
                               rust::Slice<const std::uint8_t> graphics,
                               rust::Slice<const std::uint8_t> control,
                               rust::Slice<std::uint32_t> out_pixels) {
    if (oracle_video) {
        oracle_video->render_frame(view(palette), view(graphics), view(control),
                                   mut_view(out_pixels));
    }
}

} // namespace f3rt::rust_frontend
