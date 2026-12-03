#include "sprite_check.hpp"
#include "runner.hpp"
#include "inputs.hpp"
#include "f3rt/abi/audio.h"
#include "f3rt/machine.hpp"
#include "renderer/decode.hpp"
#include "renderer/game/scene.hpp"
#include "sprites/enhancements.hpp"
#include "sprites/sprite_system.hpp"
#include "rust/cxx.h"

#include <algorithm>
#include <array>
#include <cstring>
#include <iostream>
#include <memory>
#include <sstream>
#include <stdexcept>
#include <unordered_set>

namespace f3rt::runner {

namespace rust_video = f3rt::rust_video;

namespace {
enum Key { UP, DOWN, LEFT, RIGHT, BTN1, BTN2, BTN3, COIN, START };

void apply_key(Machine &m, Key key, bool pressed) {
    switch (key) {
    case UP:
        m.set_input(1, 1, pressed);
        break;
    case DOWN:
        m.set_input(1, 2, pressed);
        break;
    case LEFT:
        m.set_input(1, 4, pressed);
        break;
    case RIGHT:
        m.set_input(1, 8, pressed);
        break;
    case BTN1:
        m.set_input(0, 1, pressed);
        break;
    case BTN2:
        m.set_input(0, 2, pressed);
        break;
    case BTN3:
        m.set_input(0, 4, pressed);
        break;
    case START:
        m.set_input(0, 0x1000, pressed);
        break;
    case COIN:
        if (pressed) m.set_system_inputs(uint8_t(m.system_inputs() & ~0x10u));
        else m.set_system_inputs(uint8_t(m.system_inputs() | 0x10u));
        break;
    }
}

struct Inputs {
    uint64_t rng;
    explicit Inputs(uint64_t seed) : rng(seed) {}
    template <class F> void step(uint64_t f, F &&apply) {
        constexpr uint32_t COIN_FRAME = 700, COIN_LEN = 20, START_BEGIN = 800, START_END = 2400,
                           PERIOD = 90, PULSE = 5, MASH_BEGIN = 1200, MASH_PERIOD = 6;
        static constexpr Key KEYS[] = {UP, DOWN, LEFT, RIGHT, BTN1, BTN2, BTN3};
        if (f == COIN_FRAME) apply(COIN, true);
        if (f == COIN_FRAME + COIN_LEN) apply(COIN, false);
        if (f >= START_BEGIN && f < START_END && f % PERIOD == 0) apply(START, true);
        if (f >= START_BEGIN && f < START_END && f % PERIOD == PULSE) apply(START, false);
        if (f >= MASH_BEGIN && f % MASH_PERIOD == 0) {
            rng = rng * 6364136223846793005ULL + 1442695040888963407ULL;
            apply(KEYS[(rng >> 33) % 7], ((rng >> 20) & 1) != 0);
        }
    }
};

void drain_audio(Machine &m) {
    std::array<int16_t, 8192> buffer;
    while (m.audio_render(buffer.data(), buffer.size() / 2) != 0) {
    }
}

bool run_one(Machine &m, uint64_t frame, const char *label, std::string &error) {
    bool ok = false;
    try {
        ok = m.run_frame();
    } catch (const std::exception &e) {
        error =
            std::string(label) + ": exception at frame " + std::to_string(frame) + ": " + e.what();
        return false;
    }
    if (!ok || m.cpu().halted) {
        std::ostringstream ss;
        ss << label << ": CPU halted at frame " << frame << " pc=0x" << std::hex << m.cpu().pc;
        error = ss.str();
        return false;
    }
    drain_audio(m);
    return true;
}

struct FrameCoverage {
    uint64_t groups = 0, entries = 0, unresolved = 0;
};

FrameCoverage cover(const Machine &m, const SpritePresentation &presentation,
                    SpriteRamState &state, std::vector<SceneSprite> *sprites) {
    std::array<DecodedSpriteEntry, MAX_PRESENTED_SPRITES> decoded;
    const auto graphics = m.graphics();
    const size_t n = decode_sprite_list(graphics.data(), int(m.roms.video.visible_y),
                                        int(m.roms.video.visible_height), decoded, state, false,
                                        &presentation);
    if (sprites) {
        sprites->clear();
        for (const auto &entry : std::span(decoded).first(n))
            sprites->push_back(scene_sprite(entry));
    }
    std::unordered_set<uint64_t> keys;
    FrameCoverage coverage;
    for (size_t i = 0; i < n; ++i) {
        if (!decoded[i].group) {
            ++coverage.unresolved;
            continue;
        }
        ++coverage.entries;
        keys.insert(decoded[i].group);
    }
    coverage.groups = keys.size();
    return coverage;
}

struct OffCheckpoint {
    uint64_t frame = 0;
    uint64_t steps = 0;
    uint64_t native_blocks = 0;
    uint32_t state_crc = 0;
};

rust::Vec<rust_video::SceneSprite> rust_sprites(const std::vector<SceneSprite> &sprites) {
    rust::Vec<rust_video::SceneSprite> out;
    out.reserve(sprites.size());
    for (const auto &s : sprites) {
        out.push_back({s.x,        s.y,      s.scale_x, s.scale_y, s.tile,     s.palette,
                       s.flip_x,   s.flip_y, s.group,   s.group_x, s.group_y, s.group_pc,
                       s.blend_weight});
    }
    return out;
}

} // namespace

SpriteCheckResult run_sprite_check(const SpriteCheckArgs &args, std::ostream *out) {
    SpriteCheckResult result;
    EnhancementSet enhancements;
    for (const auto &setting : args.enhancements) enhancements.override_setting(setting);
    auto render_enhancements = enhancements.render(VideoBackend::Gpu);
    const bool has_stages = !render_enhancements->is_empty();

    if (SpriteSystem::game_table().writes.empty()) {
        result.error = "game declares no sprite groups";
        if (out) *out << "FAIL: " << result.error << '\n';
        return result;
    }

    std::string error;
    std::vector<OffCheckpoint> off_checkpoints;
    off_checkpoints.reserve(args.frames / args.compare_every + 1);
    {
        auto off = create_strict_machine(args.rom_dir, args.set, false);
        Inputs inputs_off(args.seed);
        for (uint64_t frame = 0; frame < args.frames; ++frame) {
            if (args.inputs) {
                inputs_off.step(frame, [&](Key k, bool p) { apply_key(*off, k, p); });
            }
            if (!run_one(*off, frame, "groups off", error)) break;
            if ((frame + 1) % args.compare_every == 0 || frame + 1 == args.frames) {
                off_checkpoints.push_back(
                    {frame, off->cpu().steps, off->native_blocks(), off->state_crc()});
            }
        }
    }

    auto on = create_strict_machine(args.rom_dir, args.set, false);
    on->sprites = make_game_sprites(*on, enhancements);
    const bool groups_available = on->sprites && on->sprites->groups_active();

    Inputs inputs_on(args.seed);
    uint64_t state_compares = 0, group_frames = 0, max_groups = 0, presented_entries = 0;
    FrameCoverage total;
    std::vector<SceneSprite> latched_sprites;
    SpriteRamState latch;
    size_t checkpoint_index = 0;

    const auto diverged = [&](uint64_t frame, const char *what, const OffCheckpoint &off) {
        std::ostringstream ss;
        ss << "groups on/off diverged at frame " << frame << " (" << what
           << "): on steps=" << on->cpu().steps << " native_blocks=" << on->native_blocks()
           << std::hex << " state_crc=0x" << on->state_crc() << "; off steps=" << std::dec
           << off.steps << " native_blocks=" << off.native_blocks << std::hex << " state_crc=0x"
           << off.state_crc;
        error = ss.str();
    };

    for (uint64_t frame = 0; frame < args.frames && error.empty(); ++frame) {
        if (args.inputs) {
            inputs_on.step(frame, [&](Key k, bool p) { apply_key(*on, k, p); });
        }
        if (!run_one(*on, frame, "groups on", error)) break;
        const bool compare = (frame + 1) % args.compare_every == 0 || frame + 1 == args.frames;
        const uint32_t pre_render_crc = compare && has_stages ? on->state_crc() : 0;
        if (groups_available) {
            const SpritePresentation presentation = on->sprites->presentation();
            SpriteRamState presented_state = latch;
            const FrameCoverage coverage =
                cover(*on, presentation, presented_state, has_stages ? &latched_sprites : nullptr);
            if (has_stages) {
                auto latched = rust_sprites(latched_sprites);
                rust::Vec<rust_video::SceneSprite> presented;
                render_enhancements->present(
                    rust::Slice<const rust_video::SceneSprite>(latched.data(), latched.size()),
                    on->sprites->tracker().rust_handle(),
                    {on->ram().data(), on->ram().size()},
                    {on->main_rom().data(), on->main_rom().size()}, presented_state.flipscreen,
                    presented);
                presented_entries += presented.size();
            }
            latch = presented_state;
            total.groups += coverage.groups;
            total.entries += coverage.entries;
            total.unresolved += coverage.unresolved;
            if (coverage.groups) ++group_frames;
            max_groups = std::max(max_groups, coverage.groups);
        }
        if (compare) {
            if (has_stages && pre_render_crc != on->state_crc()) {
                error = "render enhancements changed state_crc at frame " +
                        std::to_string(frame + 1);
                break;
            }
            const OffCheckpoint &off = off_checkpoints[checkpoint_index++];
            ++state_compares;
            if (on->cpu().steps != off.steps) {
                diverged(frame, "steps", off);
                break;
            }
            if (on->native_blocks() != off.native_blocks) {
                diverged(frame, "native_blocks", off);
                break;
            }
            if (on->state_crc() != off.state_crc) {
                diverged(frame, "state_crc", off);
                break;
            }
        }
    }

    if (out) {
        on->sprites->write_report(*out);
        *out << render_enhancements->report();
    }

    bool failed = !error.empty();
    if (!error.empty() && out) *out << "FAIL: " << error << '\n';
    if (groups_available && total.entries == 0) {
        failed = true;
        if (out) *out << "FAIL: no sprite group resolved in any frame\n";
    }
    if (out) {
        *out << "  group coverage: frames_with_groups=" << group_frames
             << " mean_groups_all_frames="
             << (args.frames ? double(total.groups) / double(args.frames) : 0.0)
             << " mean_groups_active_frames="
             << (group_frames ? double(total.groups) / double(group_frames) : 0.0)
             << " max_groups_frame=" << max_groups << " grouped_entries=" << total.entries
             << " unresolved_entries=" << total.unresolved
             << " presented_entries=" << presented_entries << '\n';
    }
    result.passed = !failed;
    result.frames = on->frame();
    result.steps = on->cpu().steps;
    result.native_blocks = on->native_blocks();
    result.state_compares = state_compares;
    result.groups = max_groups;
    result.group_frames = group_frames;
    result.group_entries = total.entries;
    result.unresolved_entries = total.unresolved;
    result.max_groups_frame = max_groups;
    result.presented_entries = presented_entries;
    result.state_crc = on->state_crc();
    result.error = error;
    if (out) {
        *out << std::dec << "frames=" << on->frame() << " steps=" << on->cpu().steps
             << " native_blocks=" << on->native_blocks() << " state_compares=" << state_compares
             << " set=" << args.set << '\n'
             << (failed ? "FAIL" : "PASS") << '\n';
    }
    return result;
}

} // namespace f3rt::runner
