#include <f3rt/cpu_abi.h>
#include <stddef.h>

#ifdef F3RT_GENERATED
#include "program.h"
#endif

int f3rt_tool_main(int argc, const char *const *argv, int (*register_program)(f3_cpu *));

int main(int argc, char **argv) {
#ifdef F3RT_GENERATED
    return f3rt_tool_main(argc, (const char *const *)argv, f3_generated_register);
#else
    return f3rt_tool_main(argc, (const char *const *)argv, NULL);
#endif
}
