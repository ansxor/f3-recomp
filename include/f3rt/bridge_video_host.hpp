#pragma once
#include "rust/cxx.h"
#include <cstdint>

namespace f3rt {
class VideoProbe;
}

namespace f3rt::rust_video {

struct ProbeHost {
    VideoProbe *probe = nullptr;
    void enter(uint8_t stage);
};

} // namespace f3rt::rust_video
