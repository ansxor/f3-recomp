#version 450
// SDL fragment sampler ABI: set2/slot0 for Vulkan, texture(0)/sampler(0) for Metal.
layout(set = 2, binding = 0) uniform sampler2D overlay_texture;
layout(location = 0) in vec2 texture_uv;
layout(location = 1) in vec4 vertex_color;
layout(location = 0) out vec4 color;
void main() {
    color = vertex_color * texture(overlay_texture, texture_uv);
}
