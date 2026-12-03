// Thin C++ shell for the Rust motion proof: populate the generated host and hand it the CLI.
#include "f3rt_frontend_cxx/frontend.h"

#include "generated_config/build_identity.hpp"

#include <string>

#ifdef F3RT_GENERATED
#include "program.h"
#endif

namespace f3rt::tool {

int cmd_motion(int argc, char **argv) {
    f3rt::rust_frontend::FrontendHost host;
    host.default_set = F3RT_DEFAULT_SET;
#ifdef F3RT_DEFAULT_ROM_DIR
    host.default_rom_dir = F3RT_DEFAULT_ROM_DIR;
#endif
    host.build_identity = std::string(f3rt::netplay::default_game_id);
#ifdef F3RT_GENERATED
    host.require_default_set = true;
    host.register_generated_fn = [](f3_cpu *cpu) { return f3_generated_register(cpu) != 0; };
#endif

    rust::Vec<rust::String> args;
    for (int index = 0; index < argc; ++index) args.push_back(rust::String(argv[index]));
    return f3rt::rust_frontend::run_motion(rust::Slice<const rust::String>(args.data(), args.size()),
                                           host);
}

} // namespace f3rt::tool
