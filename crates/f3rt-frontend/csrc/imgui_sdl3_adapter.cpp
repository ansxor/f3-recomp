// Thin `noexcept` C ABI around the upstream Dear ImGui SDL3 platform backend and the
// SDL_Renderer3 / SDLGPU3 renderer backends.
//
// Only this translation unit and `crates/f3rt-frontend/src/imgui_sdl3.rs` touch ImGui's C++
// headers; `ui.rs` sees a safe Rust surface.

#include <SDL3/SDL.h>

#include <cstdint>

#include "imgui.h"
#include "imgui_impl_sdl3.h"
#include "imgui_impl_sdlrenderer3.h"
#ifdef F3RT_IMGUI_GPU
#include "imgui_impl_sdlgpu3.h"
#endif

namespace {

bool g_initialized = false;
SDL_GPUDevice* g_device = nullptr;

// dear-imgui-rs owns the frame lifecycle and requires a matching font-atlas renderer mode.
// The upstream backends upload texture requests themselves during RenderDrawData, but the Rust
// `Context` refuses to start a frame while `ImGuiBackendFlags_RendererHasTextures` is set unless a
// managed renderer consumer was installed. Clearing the flag selects the legacy atlas path, which
// those backends still service.
void use_legacy_texture_mode() { ImGui::GetIO().BackendFlags &= ~ImGuiBackendFlags_RendererHasTextures; }

SDL_GPUSampleCount sample_count(uint8_t msaa) {
    switch (msaa) {
    case 2:
        return SDL_GPU_SAMPLECOUNT_2;
    case 4:
        return SDL_GPU_SAMPLECOUNT_4;
    case 8:
        return SDL_GPU_SAMPLECOUNT_8;
    default:
        return SDL_GPU_SAMPLECOUNT_1;
    }
}

} // namespace

extern "C" {

bool f3rt_imgui_sdl3_init_for_renderer(SDL_Window* window, SDL_Renderer* renderer) noexcept {
    if (window == nullptr || renderer == nullptr || g_initialized) return false;
    ImGui::StyleColorsDark();
    // UI uses window coordinates, not the game's SDL logical presentation.
    if (!ImGui_ImplSDL3_InitForOther(window)) return false;
    if (!ImGui_ImplSDLRenderer3_Init(renderer)) {
        ImGui_ImplSDL3_Shutdown();
        return false;
    }
    use_legacy_texture_mode();
    g_initialized = true;
    return true;
}

#ifdef F3RT_IMGUI_GPU
bool f3rt_imgui_sdl3_init_for_gpu(SDL_Window* window, SDL_GPUDevice* device, uint32_t color_format,
                                  uint8_t msaa) noexcept {
    if (window == nullptr || device == nullptr || g_initialized) return false;
    ImGui::StyleColorsDark();
    if (!ImGui_ImplSDL3_InitForSDLGPU(window)) return false;
    ImGui_ImplSDLGPU3_InitInfo info;
    info.Device = device;
    info.ColorTargetFormat = static_cast<SDL_GPUTextureFormat>(color_format);
    info.MSAASamples = sample_count(msaa);
    if (!ImGui_ImplSDLGPU3_Init(&info)) {
        ImGui_ImplSDL3_Shutdown();
        return false;
    }
    use_legacy_texture_mode();
    g_initialized = true;
    g_device = device;
    return true;
}
#endif

void f3rt_imgui_sdl3_shutdown(bool is_gpu) noexcept {
    if (!g_initialized) return;
    if (is_gpu) {
#ifdef F3RT_IMGUI_GPU
        if (g_device != nullptr) SDL_WaitForGPUIdle(g_device);
        ImGui_ImplSDLGPU3_Shutdown();
#endif
    } else {
        ImGui_ImplSDLRenderer3_Shutdown();
    }
    ImGui_ImplSDL3_Shutdown();
    g_initialized = false;
    g_device = nullptr;
}

bool f3rt_imgui_sdl3_process_event(const SDL_Event* event) noexcept {
    if (!g_initialized || event == nullptr) return false;
    return ImGui_ImplSDL3_ProcessEvent(event);
}

void f3rt_imgui_sdl3_new_frame(bool is_gpu) noexcept {
    if (!g_initialized) return;
    if (is_gpu) {
#ifdef F3RT_IMGUI_GPU
        ImGui_ImplSDLGPU3_NewFrame();
#endif
    } else {
        ImGui_ImplSDLRenderer3_NewFrame();
    }
    ImGui_ImplSDL3_NewFrame();
}

void f3rt_imgui_sdl3_render_renderer(void* draw_data, SDL_Renderer* renderer) noexcept {
    if (!g_initialized || draw_data == nullptr || renderer == nullptr) return;
    ImGui_ImplSDLRenderer3_RenderDrawData(static_cast<ImDrawData*>(draw_data), renderer);
}

#ifdef F3RT_IMGUI_GPU
void f3rt_imgui_sdl3_prepare_gpu(void* draw_data, SDL_GPUCommandBuffer* command) noexcept {
    if (!g_initialized || draw_data == nullptr || command == nullptr) return;
    ImGui_ImplSDLGPU3_PrepareDrawData(static_cast<ImDrawData*>(draw_data), command);
}

void f3rt_imgui_sdl3_render_gpu(void* draw_data, SDL_GPUCommandBuffer* command,
                               SDL_GPURenderPass* pass) noexcept {
    if (!g_initialized || draw_data == nullptr || command == nullptr || pass == nullptr) return;
    ImGui_ImplSDLGPU3_RenderDrawData(static_cast<ImDrawData*>(draw_data), command, pass, nullptr);
}
#endif

} // extern "C"
