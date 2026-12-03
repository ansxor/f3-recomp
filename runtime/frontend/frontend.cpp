// Thin C++ shell for the Rust frontend: populate the generated host and hand it the CLI.
#include "f3rt_frontend_cxx/frontend.h"

#include "generated_config/build_identity.hpp"

#include <string>

#ifdef F3RT_GENERATED
#include "program.h"
#endif

int main(int argc, char **argv) {
    f3rt::rust_frontend::FrontendHost host;
    host.default_set = F3RT_DEFAULT_SET;
#ifdef F3RT_DEFAULT_ROM_DIR
    host.default_rom_dir = F3RT_DEFAULT_ROM_DIR;
#endif
    host.build_identity = std::string(f3rt::netplay::default_game_id);
#ifdef F3RT_GAME
    host.require_default_set = true;
#endif
#ifdef F3RT_GENERATED
    host.register_generated_fn = [](f3_cpu *cpu) { return f3_generated_register(cpu) != 0; };
#endif

    rust::Vec<rust::String> args;
    for (int index = 1; index < argc; ++index) args.push_back(rust::String(argv[index]));
    return f3rt::rust_frontend::run_frontend(rust::Slice<const rust::String>(args.data(), args.size()),
                                             host);
}
