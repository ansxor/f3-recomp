#include "build_identity.h"
#include "program.h"

int f3rt_main(int argc, const char *const *argv, const char *set, const char *rom_dir,
              const char *identity, int (*register_program)(f3_cpu *));

int main(int argc, char **argv) {
    return f3rt_main(argc - 1, (const char *const *)(argv + 1), F3RT_DEFAULT_SET, F3RT_DEFAULT_ROM_DIR,
                     F3_BUILD_IDENTITY, f3_generated_register);
}
