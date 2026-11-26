// SPDX-License-Identifier: GPL-3.0-or-later
#include <EGL/egl.h>
#include <GLES3/gl3.h>

#ifdef _WIN32
#include <EGL/eglext.h>
#include <EGL/eglext_angle.h>
#include <windows.h>
#else
#include <time.h>
#include <vulkan/vulkan.h>
#endif

#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

enum { BENCH_WIDTH = 1280, BENCH_HEIGHT = 720 };

static void fail(const char *message) {
    fprintf(stderr, "%s\n", message);
    exit(EXIT_FAILURE);
}

#ifndef _WIN32
static void check_vk(VkResult result, const char *operation) {
    if (result != VK_SUCCESS) {
        fprintf(stderr, "%s failed with VkResult %d\n", operation, result);
        exit(EXIT_FAILURE);
    }
}

static void probe_vulkan(void) {
    enum { BUFFER_BYTES = 4096 };
    const uint32_t expected = 0x13579bdf;
    const VkApplicationInfo app = {
        .sType = VK_STRUCTURE_TYPE_APPLICATION_INFO,
        .pApplicationName = "OpenWSA guest GPU probe",
        .apiVersion = VK_API_VERSION_1_1,
    };
    const VkInstanceCreateInfo instance_info = {
        .sType = VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO,
        .pApplicationInfo = &app,
    };
    VkInstance instance;
    check_vk(vkCreateInstance(&instance_info, NULL, &instance), "vkCreateInstance");

    uint32_t count = 0;
    check_vk(vkEnumeratePhysicalDevices(instance, &count, NULL), "vkEnumeratePhysicalDevices");
    if (count == 0) {
        fail("Vulkan reported no physical devices");
    }
    VkPhysicalDevice *devices = calloc(count, sizeof(*devices));
    if (!devices) {
        fail("Unable to allocate the Vulkan device list");
    }
    check_vk(vkEnumeratePhysicalDevices(instance, &count, devices), "vkEnumeratePhysicalDevices");
    VkPhysicalDevice physical = devices[0];
    free(devices);

    VkPhysicalDeviceProperties properties;
    vkGetPhysicalDeviceProperties(physical, &properties);
    printf("Vulkan device=%s vendor=0x%04x device=0x%04x type=%u api=%u.%u.%u\n",
           properties.deviceName, properties.vendorID, properties.deviceID,
           (unsigned)properties.deviceType, VK_API_VERSION_MAJOR(properties.apiVersion),
           VK_API_VERSION_MINOR(properties.apiVersion), VK_API_VERSION_PATCH(properties.apiVersion));

    vkGetPhysicalDeviceQueueFamilyProperties(physical, &count, NULL);
    VkQueueFamilyProperties *families = calloc(count, sizeof(*families));
    if (!families) {
        fail("Unable to allocate the Vulkan queue family list");
    }
    vkGetPhysicalDeviceQueueFamilyProperties(physical, &count, families);
    uint32_t family = 0;
    while (family < count && !(families[family].queueFlags & VK_QUEUE_GRAPHICS_BIT)) {
        ++family;
    }
    free(families);
    if (family == count) {
        fail("Vulkan device has no graphics queue");
    }

    const float priority = 1.0f;
    const VkDeviceQueueCreateInfo queue_info = {
        .sType = VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO,
        .queueFamilyIndex = family,
        .queueCount = 1,
        .pQueuePriorities = &priority,
    };
    const VkDeviceCreateInfo device_info = {
        .sType = VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO,
        .queueCreateInfoCount = 1,
        .pQueueCreateInfos = &queue_info,
    };
    VkDevice device;
    check_vk(vkCreateDevice(physical, &device_info, NULL, &device), "vkCreateDevice");
    VkQueue queue;
    vkGetDeviceQueue(device, family, 0, &queue);

    const VkBufferCreateInfo buffer_info = {
        .sType = VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO,
        .size = BUFFER_BYTES,
        .usage = VK_BUFFER_USAGE_TRANSFER_DST_BIT,
    };
    VkBuffer buffer;
    check_vk(vkCreateBuffer(device, &buffer_info, NULL, &buffer), "vkCreateBuffer");
    VkMemoryRequirements requirements;
    vkGetBufferMemoryRequirements(device, buffer, &requirements);
    VkPhysicalDeviceMemoryProperties memory_properties;
    vkGetPhysicalDeviceMemoryProperties(physical, &memory_properties);

    uint32_t type = 0;
    for (; type < memory_properties.memoryTypeCount; ++type) {
        const VkMemoryPropertyFlags flags = memory_properties.memoryTypes[type].propertyFlags;
        if ((requirements.memoryTypeBits & (1u << type)) && (flags & VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT)) {
            break;
        }
    }
    if (type == memory_properties.memoryTypeCount) {
        fail("Vulkan buffer has no host-visible memory type");
    }
    const VkMemoryAllocateInfo allocate_info = {
        .sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
        .allocationSize = requirements.size,
        .memoryTypeIndex = type,
    };
    VkDeviceMemory memory;
    check_vk(vkAllocateMemory(device, &allocate_info, NULL, &memory), "vkAllocateMemory");
    check_vk(vkBindBufferMemory(device, buffer, memory, 0), "vkBindBufferMemory");

    const VkCommandPoolCreateInfo pool_info = {
        .sType = VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO,
        .queueFamilyIndex = family,
    };
    VkCommandPool pool;
    check_vk(vkCreateCommandPool(device, &pool_info, NULL, &pool), "vkCreateCommandPool");
    const VkCommandBufferAllocateInfo command_info = {
        .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO,
        .commandPool = pool,
        .level = VK_COMMAND_BUFFER_LEVEL_PRIMARY,
        .commandBufferCount = 1,
    };
    VkCommandBuffer command;
    check_vk(vkAllocateCommandBuffers(device, &command_info, &command), "vkAllocateCommandBuffers");
    const VkCommandBufferBeginInfo begin = {
        .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO,
        .flags = VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT,
    };
    check_vk(vkBeginCommandBuffer(command, &begin), "vkBeginCommandBuffer");
    vkCmdFillBuffer(command, buffer, 0, BUFFER_BYTES, expected);
    const VkMemoryBarrier barrier = {
        .sType = VK_STRUCTURE_TYPE_MEMORY_BARRIER,
        .srcAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT,
        .dstAccessMask = VK_ACCESS_HOST_READ_BIT,
    };
    vkCmdPipelineBarrier(command, VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_HOST_BIT,
                         0, 1, &barrier, 0, NULL, 0, NULL);
    check_vk(vkEndCommandBuffer(command), "vkEndCommandBuffer");

    const VkFenceCreateInfo fence_info = { .sType = VK_STRUCTURE_TYPE_FENCE_CREATE_INFO };
    VkFence fence;
    check_vk(vkCreateFence(device, &fence_info, NULL, &fence), "vkCreateFence");
    const VkSubmitInfo submit = {
        .sType = VK_STRUCTURE_TYPE_SUBMIT_INFO,
        .commandBufferCount = 1,
        .pCommandBuffers = &command,
    };
    check_vk(vkQueueSubmit(queue, 1, &submit, fence), "vkQueueSubmit");
    check_vk(vkWaitForFences(device, 1, &fence, VK_TRUE, 10000000000ULL), "vkWaitForFences");

    void *mapped;
    check_vk(vkMapMemory(device, memory, 0, VK_WHOLE_SIZE, 0, &mapped), "vkMapMemory");
    if (!(memory_properties.memoryTypes[type].propertyFlags & VK_MEMORY_PROPERTY_HOST_COHERENT_BIT)) {
        const VkMappedMemoryRange range = {
            .sType = VK_STRUCTURE_TYPE_MAPPED_MEMORY_RANGE,
            .memory = memory,
            .size = VK_WHOLE_SIZE,
        };
        check_vk(vkInvalidateMappedMemoryRanges(device, 1, &range), "vkInvalidateMappedMemoryRanges");
    }
    const uint32_t *words = mapped;
    for (size_t i = 0; i < BUFFER_BYTES / sizeof(*words); ++i) {
        if (words[i] != expected) {
            fail("Vulkan buffer readback differs from vkCmdFillBuffer value");
        }
    }

    vkUnmapMemory(device, memory);
    vkDestroyFence(device, fence, NULL);
    vkDestroyCommandPool(device, pool, NULL);
    vkDestroyBuffer(device, buffer, NULL);
    vkFreeMemory(device, memory, NULL);
    vkDestroyDevice(device, NULL);
    vkDestroyInstance(instance, NULL);
    puts("VULKAN=PASS");
}
#endif

static GLuint compile_shader(GLenum type, const char *source) {
    GLuint shader = glCreateShader(type);
    glShaderSource(shader, 1, &source, NULL);
    glCompileShader(shader);
    GLint compiled = GL_FALSE;
    glGetShaderiv(shader, GL_COMPILE_STATUS, &compiled);
    if (!compiled) {
        char log[1024] = {0};
        glGetShaderInfoLog(shader, sizeof(log), NULL, log);
        fprintf(stderr, "GLES shader compilation failed: %s\n", log);
        exit(EXIT_FAILURE);
    }
    return shader;
}

static GLuint create_benchmark_program(void) {
    const char *vertex =
        "#version 300 es\n"
        "void main() {\n"
        "  vec2 p = vec2((gl_VertexID << 1) & 2, gl_VertexID & 2);\n"
        "  gl_Position = vec4(p * 2.0 - 1.0, 0.0, 1.0);\n"
        "}\n";
    const char *fragment =
        "#version 300 es\n"
        "precision highp float;\n"
        "precision highp int;\n"
        "uniform uint frame;\n"
        "out vec4 color;\n"
        "void main() {\n"
        "  uint value = uint(gl_FragCoord.x) + 1280u * uint(gl_FragCoord.y) + frame;\n"
        "  for (int i = 0; i < 12; ++i) {\n"
        "    value ^= value >> 16u;\n"
        "    value *= 1664525u;\n"
        "    value += 1013904223u;\n"
        "  }\n"
        "  color = vec4(float(value & 255u), float((value >> 8u) & 255u),\n"
        "               float((value >> 16u) & 255u), 255.0) / 255.0;\n"
        "}\n";
    GLuint vs = compile_shader(GL_VERTEX_SHADER, vertex);
    GLuint fs = compile_shader(GL_FRAGMENT_SHADER, fragment);
    GLuint program = glCreateProgram();
    glAttachShader(program, vs);
    glAttachShader(program, fs);
    glLinkProgram(program);
    glDeleteShader(vs);
    glDeleteShader(fs);
    GLint linked = GL_FALSE;
    glGetProgramiv(program, GL_LINK_STATUS, &linked);
    if (!linked) {
        char log[1024] = {0};
        glGetProgramInfoLog(program, sizeof(log), NULL, log);
        fprintf(stderr, "GLES program link failed: %s\n", log);
        exit(EXIT_FAILURE);
    }
    return program;
}

static void draw_benchmark_frame(GLint frame_uniform, uint32_t frame) {
    const int x = 13;
    const int y = 7;
    glUniform1ui(frame_uniform, frame);
    glDrawArrays(GL_TRIANGLES, 0, 3);
    GLubyte pixel[4] = {0};
    glReadPixels(x, y, 1, 1, GL_RGBA, GL_UNSIGNED_BYTE, pixel);
    uint32_t value = x + BENCH_WIDTH * y + frame;
    for (int i = 0; i < 12; ++i) {
        value ^= value >> 16;
        value = value * 1664525u + 1013904223u;
    }
    const GLubyte expected[] = {(GLubyte)value, (GLubyte)(value >> 8), (GLubyte)(value >> 16), 255};
    if (memcmp(pixel, expected, sizeof(pixel)) != 0) {
        fail("GLES benchmark pixel readback differs from the shader result");
    }
}

static double monotonic_seconds(void) {
#ifdef _WIN32
    LARGE_INTEGER ticks;
    LARGE_INTEGER frequency;
    if (!QueryPerformanceCounter(&ticks) || !QueryPerformanceFrequency(&frequency)) {
        fail("Unable to read the performance counter");
    }
    return (double)ticks.QuadPart / (double)frequency.QuadPart;
#else
    struct timespec time;
    if (clock_gettime(CLOCK_MONOTONIC, &time) != 0) {
        fail("Unable to read the monotonic clock");
    }
    return (double)time.tv_sec + (double)time.tv_nsec * 1e-9;
#endif
}

static void benchmark_gles(void) {
    enum { WARMUP_FRAMES = 30, SAMPLE_FRAMES = 120, SAMPLES = 5 };
    GLuint program = create_benchmark_program();
    glUseProgram(program);
    GLint frame_uniform = glGetUniformLocation(program, "frame");
    if (frame_uniform < 0) {
        fail("GLES benchmark frame uniform is unavailable");
    }
    glViewport(0, 0, BENCH_WIDTH, BENCH_HEIGHT);
    glDisable(GL_DITHER);
    uint32_t frame = 0;
    for (; frame < WARMUP_FRAMES; ++frame) {
        draw_benchmark_frame(frame_uniform, frame);
    }
    for (int sample = 1; sample <= SAMPLES; ++sample) {
        double start = monotonic_seconds();
        for (int i = 0; i < SAMPLE_FRAMES; ++i) {
            draw_benchmark_frame(frame_uniform, frame++);
        }
        double elapsed = monotonic_seconds() - start;
        if (glGetError() != GL_NO_ERROR || elapsed <= 0) {
            fail("GLES benchmark sample failed");
        }
        printf("GLES_BENCH_SAMPLE=%d width=%d height=%d frames=%d seconds=%.6f fps=%.2f\n",
               sample, BENCH_WIDTH, BENCH_HEIGHT, SAMPLE_FRAMES, elapsed, SAMPLE_FRAMES / elapsed);
    }
    glDeleteProgram(program);
}

static EGLDisplay get_display(void) {
#ifdef _WIN32
    PFNEGLGETPLATFORMDISPLAYEXTPROC get_platform_display =
        (PFNEGLGETPLATFORMDISPLAYEXTPROC)eglGetProcAddress("eglGetPlatformDisplayEXT");
    if (!get_platform_display) {
        fail("ANGLE platform display is unavailable");
    }
    const EGLint attributes[] = {
        EGL_PLATFORM_ANGLE_TYPE_ANGLE, EGL_PLATFORM_ANGLE_TYPE_VULKAN_ANGLE, EGL_NONE,
    };
    return get_platform_display(EGL_PLATFORM_ANGLE_ANGLE, EGL_DEFAULT_DISPLAY, attributes);
#else
    return eglGetDisplay(EGL_DEFAULT_DISPLAY);
#endif
}

static void probe_gles(int benchmark) {
    EGLDisplay display = get_display();
    if (display == EGL_NO_DISPLAY || !eglInitialize(display, NULL, NULL) ||
        !eglBindAPI(EGL_OPENGL_ES_API)) {
        fail("Unable to initialize EGL for OpenGL ES");
    }
    const EGLint config_attrs[] = {
        EGL_SURFACE_TYPE, EGL_PBUFFER_BIT, EGL_RENDERABLE_TYPE, EGL_OPENGL_ES3_BIT,
        EGL_RED_SIZE, 8, EGL_GREEN_SIZE, 8, EGL_BLUE_SIZE, 8, EGL_ALPHA_SIZE, 8, EGL_NONE,
    };
    EGLConfig config;
    EGLint count = 0;
    if (!eglChooseConfig(display, config_attrs, &config, 1, &count) || count != 1) {
        fail("No EGL config for an RGBA OpenGL ES 3 pbuffer");
    }
    const EGLint surface_attrs[] = { EGL_WIDTH, benchmark ? BENCH_WIDTH : 16,
                                    EGL_HEIGHT, benchmark ? BENCH_HEIGHT : 16, EGL_NONE };
    const EGLint context_attrs[] = { EGL_CONTEXT_CLIENT_VERSION, 3, EGL_NONE };
    EGLSurface surface = eglCreatePbufferSurface(display, config, surface_attrs);
    EGLContext context = eglCreateContext(display, config, EGL_NO_CONTEXT, context_attrs);
    if (surface == EGL_NO_SURFACE || context == EGL_NO_CONTEXT ||
        !eglMakeCurrent(display, surface, surface, context)) {
        fail("Unable to make the GLES pbuffer current");
    }
    const GLubyte *renderer = glGetString(GL_RENDERER);
    const GLubyte *version = glGetString(GL_VERSION);
    if (!renderer || !version) {
        fail("GLES renderer or version is unavailable");
    }
    printf("GLES renderer=%s version=%s\n", (const char *)renderer, (const char *)version);

    GLubyte pixel[4] = {0};
    const GLubyte expected[4] = {255, 0, 255, 255};
    glClearColor(1.0f, 0.0f, 1.0f, 1.0f);
    glClear(GL_COLOR_BUFFER_BIT);
    glReadPixels(8, 8, 1, 1, GL_RGBA, GL_UNSIGNED_BYTE, pixel);
    if (glGetError() != GL_NO_ERROR || memcmp(pixel, expected, sizeof(pixel)) != 0) {
        fail("GLES pixel readback differs from the clear color");
    }
    if (benchmark) {
        benchmark_gles();
    }
    eglMakeCurrent(display, EGL_NO_SURFACE, EGL_NO_SURFACE, EGL_NO_CONTEXT);
    eglDestroyContext(display, context);
    eglDestroySurface(display, surface);
    eglTerminate(display);
    puts(benchmark ? "GLES_BENCH=PASS" : "GLES=PASS");
}

int main(int argc, char **argv) {
    setvbuf(stdout, NULL, _IONBF, 0);
    if (argc == 2 && strcmp(argv[1], "gles") == 0) {
        probe_gles(0);
    } else if (argc == 2 && strcmp(argv[1], "gles-bench") == 0) {
        probe_gles(1);
#ifndef _WIN32
    } else if (argc == 2 && strcmp(argv[1], "vulkan") == 0) {
        probe_vulkan();
#endif
    } else {
#ifdef _WIN32
        fail("Usage: guest-gpu-probe gles|gles-bench");
#else
        fail("Usage: guest-gpu-probe vulkan|gles|gles-bench");
#endif
    }
    return EXIT_SUCCESS;
}
