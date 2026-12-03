#include "sprites/enhancements.hpp"
#include "generated_config/enhancements.hpp"
#include "f3rt/game_video.hpp"
#include "rust/cxx.h"
#include <ostream>
#include <stdexcept>
#include <string>

namespace f3rt {

EnhancementSet::EnhancementSet() : m_inner(rust_sprites::new_enhancement_set()) {
    if (std::string_view(F3RT_DEFAULT_SET) == "commandw") {
        m_inner->push_entry("full-detail", rust_sprites::EnhancementKind::FullDetail);
        m_entries.push_back({"full-detail", "full_detail", [](rust_video::RenderEnhancements &stages) {
                                 stages.push_full_detail(int(geometry::FIRST_LINE),
                                                         int(geometry::HEIGHT));
                             }});
    }
    for (const auto &hold : game_config::flicker_holds) {
        m_inner->push_entry(hold.name, rust_sprites::EnhancementKind::FlickerHold);
        m_entries.push_back({hold.name, "flicker_hold",
                             [hold](rust_video::RenderEnhancements &stages) {
                                 stages.push_flicker_hold(
                                     hold.name, hold.group_class, hold.anchor_class, hold.period,
                                     hold.follow == game_config::FlickerHold::Follow::Self);
                             }});
    }
}

EnhancementSet &EnhancementSet::override_setting(std::string_view setting) {
    try {
        m_inner->override_setting(rust::Str(setting.data(), setting.size()));
    } catch (const rust::Error &error) {
        throw std::invalid_argument(error.what());
    }
    return *this;
}

EnhancementSet &EnhancementSet::set(std::string_view name, bool enabled) {
    try {
        m_inner->set(rust::Str(name.data(), name.size()), enabled);
    } catch (const rust::Error &error) {
        throw std::invalid_argument(error.what());
    }
    return *this;
}

bool EnhancementSet::enabled(std::string_view name, VideoBackend backend) const {
    return m_inner->is_enabled(rust::Str(name.data(), name.size()), backend == VideoBackend::Gpu);
}

void EnhancementSet::list(std::ostream &out) const { out << m_inner->list(); }

rust::Box<rust_video::RenderEnhancements> EnhancementSet::render(VideoBackend backend) const {
    auto stages = rust_video::new_render_enhancements(game_config::game_frame_counter);
    for (const auto &entry : m_entries) {
        if (enabled(entry.name, backend)) entry.push(*stages);
    }
    return stages;
}

}
