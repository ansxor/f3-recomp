#pragma once
#include "f3rt/game_video.hpp"
#include "f3rt_video_cxx/video.h"
#include "renderer/game/scene.hpp"
#include "renderer/game/scene_snapshot.hpp"
#include <cstddef>
#include <cstdint>
#include <exception>
#include <iosfwd>
#include <memory>
#include <span>
#include <vector>

namespace f3rt {

// The game-side frame driver: thin host façade over the `GameVideo` owned by the Rust `Machine`,
// keeping the `VideoProbe` and snapshot-slot bindings.
class GameVideo {
public:
    explicit GameVideo(Machine &machine);
    GameVideo(Machine &machine, rust::Box<rust_video::RenderEnhancements> enhancements);
    GameVideo(const GameVideo &) = delete;
    GameVideo &operator=(const GameVideo &) = delete;
    ~GameVideo();
    void reset();
    void render_frame();
    // After Machine::reset already reset the Rust video: refresh the host capture slot only.
    void capture_fallback();
    // After Machine::run_frame / load_state captured into the Rust snapshot slot: mark the Rust
    // snapshot authoritative so GPU presentation never flushes a stale C++ mirror over it.
    void mark_snapshot_rust_authoritative();
    void rethrow_probe_error();
    void set_probe(VideoProbe *probe);
    void probe_enter(unsigned stage) noexcept;
    void report(std::ostream &output) const;

    // The newest scanout snapshot. Overwritten in place at each VBSTART capture unless a capture
    // target is set.
    const SceneSnapshot &scene_snapshot() const;
    void set_snapshot_target(SceneSnapshot *target);
    void detach_snapshot_target(SceneSnapshot *target);

    // Oracle diagnostics: identical queries to the retired C++ decoders, answered from Rust.
    ScenePixel playfield_pixel(unsigned layer, int x, int y, bool flipped, bool alt = false) const;
    ScenePixel text_pixel(int x, int y, bool flipped) const;
    SceneRow row(unsigned screen_y) const;
    std::vector<SceneSprite> sprite_snapshot() const;
    void raster_sprites(std::span<uint16_t> plane) const;

    size_t state_size() const;
    void materialize_native() const;

private:
    SceneSnapshot &next_snapshot_slot() const;
    uintptr_t handle() const;

    Machine &m_machine;
    uint64_t m_video_token = 0;
    VideoProbe *m_probe = nullptr;
    std::exception_ptr m_probe_error;
    std::unique_ptr<SceneSnapshot> m_snapshot_storage;
    SceneSnapshot *m_snapshot_target = nullptr;
};

} // namespace f3rt
