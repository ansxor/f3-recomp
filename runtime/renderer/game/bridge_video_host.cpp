#include "f3rt/bridge_video_host.hpp"
#include "f3rt/game_video.hpp"

namespace f3rt::rust_video {

void ProbeHost::enter(uint8_t stage) {
    if (probe) probe->enter(VideoStage(stage));
}

} // namespace f3rt::rust_video
