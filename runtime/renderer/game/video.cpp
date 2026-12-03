#include "renderer/game/video.hpp"
#include "generated_config/enhancements.hpp"
#include "f3rt/machine.hpp"
#include "rust/cxx.h"
#include <ostream>
#include <stdexcept>

namespace f3rt {
namespace {

// The renderer is compiled against games/<game>/config.toml [video]; a ROM set carrying different
// geometry must never be drawn with it.
Machine &require_matching_video(Machine &machine) {
    if (!game_config::matches(machine.roms.video))
        throw std::runtime_error(
            "Game video geometry (rotation/sprite lag/visible window/extend/alternate maps) "
            "differs from the geometry this build was configured for");
    return machine;
}

extern "C" void probe_enter_trampoline(void *userdata, uint8_t stage) noexcept {
    static_cast<GameVideo *>(userdata)->probe_enter(stage);
}

} // namespace

GameVideo::GameVideo(Machine &machine)
    : GameVideo(machine,
                rust_video::new_render_enhancements(game_config::game_frame_counter)) {}

GameVideo::GameVideo(Machine &machine, rust::Box<rust_video::RenderEnhancements> enhancements)
    : m_machine(require_matching_video(machine)),
      m_snapshot_storage(std::make_unique<SceneSnapshot>(machine.roms.video)) {
    m_video_token = m_machine.install_video(
        m_machine.roms.video, rust_video::release_render_enhancements(std::move(enhancements)));
    set_snapshot_target(nullptr);
    reset();
}

GameVideo::~GameVideo() {
    if (m_snapshot_target) {
        m_snapshot_target->bind_owner(nullptr);
        m_snapshot_target = nullptr;
    }
    m_machine.clear_video(m_video_token);
}

uintptr_t GameVideo::handle() const {
    return const_cast<GameVideo *>(this)->m_machine.game_video_handle();
}

SceneSnapshot &GameVideo::next_snapshot_slot() const {
    return m_snapshot_target ? *m_snapshot_target : *m_snapshot_storage;
}

void GameVideo::set_snapshot_target(SceneSnapshot *target) {
    if (m_snapshot_target && m_snapshot_target != target) {
        m_snapshot_target->bind_owner(nullptr);
    }
    m_snapshot_target = target;
    if (m_snapshot_target) {
        m_snapshot_target->bind_owner(this);
    }
    auto &slot = const_cast<GameVideo *>(this)->next_snapshot_slot();
    m_machine.set_snapshot_target(
        reinterpret_cast<uintptr_t>(&slot.destination()));
}

void GameVideo::detach_snapshot_target(SceneSnapshot *target) {
    if (m_snapshot_target == target) {
        set_snapshot_target(nullptr);
    }
}

void GameVideo::capture_fallback() {
    auto &slot = const_cast<GameVideo *>(this)->next_snapshot_slot();
    slot.capture_fallback();
    slot.refresh();
}

void GameVideo::mark_snapshot_rust_authoritative() {
    next_snapshot_slot().mark_rust_authoritative();
}

void GameVideo::rethrow_probe_error() {
    if (m_probe_error) {
        auto error = std::exchange(m_probe_error, nullptr);
        std::rethrow_exception(error);
    }
}

void GameVideo::reset() {
    m_machine.reset_video();
    capture_fallback();
}

void GameVideo::render_frame() {
    m_machine.render_frame_now();
    rethrow_probe_error();
    auto &slot = next_snapshot_slot();
    slot.mark_rust_authoritative();
    slot.refresh();
}

void GameVideo::set_probe(VideoProbe *probe) {
    m_probe = probe;
    m_probe_error = nullptr;
    m_machine.set_video_probe(probe ? reinterpret_cast<uintptr_t>(&probe_enter_trampoline) : 0,
                              probe ? this : nullptr);
}

void GameVideo::probe_enter(unsigned stage) noexcept {
    if (!m_probe || m_probe_error) return;
    try {
        m_probe->enter(VideoStage(stage));
    } catch (...) {
        m_probe_error = std::current_exception();
    }
}

const SceneSnapshot &GameVideo::scene_snapshot() const {
    auto &snapshot = const_cast<GameVideo *>(this)->next_snapshot_slot();
    snapshot.refresh();
    return snapshot;
}

ScenePixel GameVideo::playfield_pixel(unsigned layer, int x, int y, bool flipped, bool alt) const {
    const auto pixel = rust_video::game_video_playfield_pixel(
        handle(), layer, x, y, flipped, m_machine.graphics_assets.inner(), alt);
    return {pixel.palette, pixel.flags};
}

ScenePixel GameVideo::text_pixel(int x, int y, bool flipped) const {
    const auto pixel = rust_video::game_video_text_pixel(handle(), x, y, flipped);
    return {pixel.palette, pixel.flags};
}

SceneRow GameVideo::row(unsigned screen_y) const {
    const auto row = rust_video::game_video_row(handle(), screen_y);
    SceneRow out{};
    for (unsigned i = 0; i < 4; ++i) {
        const auto &pf = row.playfields[i];
        out.playfields[i].layer = {pf.layer.priority,    pf.layer.blend_mode,
                                   pf.layer.clip_enabled, pf.layer.clip_inverted,
                                   pf.layer.clip_inverse, pf.layer.enabled,
                                   pf.layer.blend_select, pf.layer.mosaic};
        out.playfields[i].source_x = pf.source_x;
        out.playfields[i].source_y = pf.source_y;
        out.playfields[i].x_step = pf.x_step;
        out.playfields[i].y_step = pf.y_step;
        out.playfields[i].y_fraction = pf.y_fraction;
        out.playfields[i].palette_add = pf.palette_add;
        out.playfields[i].alt_map = pf.alt_map;
        out.playfields[i].empty_row = pf.empty_row;
        out.playfields[i].full_res_offset = pf.full_res_offset;
        const auto &sp = row.sprites[i];
        out.sprites[i] = {sp.priority,    sp.blend_mode,  sp.clip_enabled, sp.clip_inverted,
                          sp.clip_inverse, sp.enabled,     sp.blend_select, sp.mosaic};
        out.clips[i] = {row.clips[i].left, row.clips[i].right};
        out.blend[i] = row.blend[i];
    }
    out.text = {row.text.priority,   row.text.blend_mode,  row.text.clip_enabled,
                row.text.clip_inverted, row.text.clip_inverse, row.text.enabled,
                row.text.blend_select,  row.text.mosaic};
    out.background = row.background;
    out.text_x = row.text_x;
    out.text_y = row.text_y;
    out.mosaic_period = row.mosaic_period;
    out.bitmap = row.bitmap;
    out.palette_15bit = row.palette_15bit;
    out.blur = row.blur;
    return out;
}

std::vector<SceneSprite> GameVideo::sprite_snapshot() const {
    std::vector<rust_video::SceneSprite> buffer(MAX_HARDWARE_SPRITES);
    const size_t count = rust_video::game_video_sprite_list(
        handle(), rust::Slice<rust_video::SceneSprite>(buffer.data(), buffer.size()));
    std::vector<SceneSprite> out;
    out.reserve(count);
    for (size_t i = 0; i < count; ++i) {
        const auto &s = buffer[i];
        out.push_back({s.x,        s.y,        s.scale_x, s.scale_y, s.tile,     s.palette,
                       s.flip_x,   s.flip_y,   s.group,   s.group_x, s.group_y, s.group_pc,
                       s.blend_weight});
    }
    return out;
}

void GameVideo::raster_sprites(std::span<uint16_t> plane) const {
    rust_video::game_video_raster_sprites(
        handle(), m_machine.graphics_assets.inner(),
        rust::Slice<uint16_t>(plane.data(), plane.size()));
}

void GameVideo::report(std::ostream &output) const {
    output << rust_video::game_video_report(handle());
}

size_t GameVideo::state_size() const { return rust_video::game_video_state_size(handle()); }

void GameVideo::materialize_native() const {
    auto &slot = const_cast<GameVideo *>(this)->next_snapshot_slot();
    rust_video::game_video_materialize_native(handle(), m_machine.graphics_assets.inner(),
                                              slot.destination());
}

} // namespace f3rt
