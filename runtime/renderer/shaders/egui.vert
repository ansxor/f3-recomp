#version 450
// SDL vertex uniform ABI: set1/slot0 for Vulkan, buffer(0) for Metal.
layout(std140, set = 1, binding = 0) uniform Parameters {
    vec4 transform; // xy scale, zw translation from points to clip space
} params;
layout(location = 0) in vec2 position;
layout(location = 1) in vec2 uv;
layout(location = 2) in vec4 color;
layout(location = 0) out vec2 texture_uv;
layout(location = 1) out vec4 vertex_color;
void main() {
    gl_Position = vec4(position * params.transform.xy + params.transform.zw, 0.0, 1.0);
    texture_uv = uv;
    vertex_color = color;
}
