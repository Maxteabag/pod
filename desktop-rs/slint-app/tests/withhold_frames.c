// A Vulkan layer for the display-off check: while the file named by
// CLARP_TEST_WITHHOLD exists no swapchain image comes free, so acquiring one
// blocks until its timeout, as it does while a display is off. Appends one
// line per presented frame and per ended wait to CLARP_TEST_WITHHOLD.log.
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/syscall.h>
#include <time.h>
#include <unistd.h>
#include <vulkan/vulkan.h>
#include <vulkan/vk_layer.h>

static PFN_vkGetInstanceProcAddr next_instance_proc;
static PFN_vkGetDeviceProcAddr next_device_proc;
static PFN_vkAcquireNextImageKHR next_acquire;
static PFN_vkQueuePresentKHR next_present;

static void note(const char *what) {
    const char *flag = getenv("CLARP_TEST_WITHHOLD");
    if (!flag) return;
    char path[4096];
    snprintf(path, sizeof path, "%s.log", flag);
    FILE *log = fopen(path, "a");
    if (!log) return;
    fprintf(log, "%s %s\n", what, syscall(SYS_gettid) == getpid() ? "ui" : "other");
    fclose(log);
}

static uint64_t now(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return (uint64_t)t.tv_sec * 1000000000u + (uint64_t)t.tv_nsec;
}

static VKAPI_ATTR VkResult VKAPI_CALL acquire(VkDevice device, VkSwapchainKHR chain, uint64_t timeout,
                                              VkSemaphore semaphore, VkFence fence, uint32_t *index) {
    const char *flag = getenv("CLARP_TEST_WITHHOLD");
    uint64_t began = now();
    while (flag && access(flag, F_OK) == 0) {
        if (now() - began >= timeout) {
            note("withheld");
            return VK_TIMEOUT;
        }
        usleep(2000);
    }
    return next_acquire(device, chain, timeout, semaphore, fence, index);
}

static VKAPI_ATTR VkResult VKAPI_CALL present(VkQueue queue, const VkPresentInfoKHR *info) {
    note("presented");
    return next_present(queue, info);
}

static VKAPI_ATTR VkResult VKAPI_CALL create_instance(const VkInstanceCreateInfo *info,
                                                      const VkAllocationCallbacks *allocator, VkInstance *instance) {
    VkLayerInstanceCreateInfo *link = (VkLayerInstanceCreateInfo *)info->pNext;
    while (link && !(link->sType == VK_STRUCTURE_TYPE_LOADER_INSTANCE_CREATE_INFO && link->function == VK_LAYER_LINK_INFO))
        link = (VkLayerInstanceCreateInfo *)link->pNext;
    if (!link) return VK_ERROR_INITIALIZATION_FAILED;
    next_instance_proc = link->u.pLayerInfo->pfnNextGetInstanceProcAddr;
    link->u.pLayerInfo = link->u.pLayerInfo->pNext;
    return ((PFN_vkCreateInstance)next_instance_proc(NULL, "vkCreateInstance"))(info, allocator, instance);
}

static VKAPI_ATTR VkResult VKAPI_CALL create_device(VkPhysicalDevice physical, const VkDeviceCreateInfo *info,
                                                    const VkAllocationCallbacks *allocator, VkDevice *device) {
    VkLayerDeviceCreateInfo *link = (VkLayerDeviceCreateInfo *)info->pNext;
    while (link && !(link->sType == VK_STRUCTURE_TYPE_LOADER_DEVICE_CREATE_INFO && link->function == VK_LAYER_LINK_INFO))
        link = (VkLayerDeviceCreateInfo *)link->pNext;
    if (!link) return VK_ERROR_INITIALIZATION_FAILED;
    PFN_vkGetInstanceProcAddr instance_proc = link->u.pLayerInfo->pfnNextGetInstanceProcAddr;
    next_device_proc = link->u.pLayerInfo->pfnNextGetDeviceProcAddr;
    link->u.pLayerInfo = link->u.pLayerInfo->pNext;
    VkResult made = ((PFN_vkCreateDevice)instance_proc(NULL, "vkCreateDevice"))(physical, info, allocator, device);
    if (made == VK_SUCCESS) {
        next_acquire = (PFN_vkAcquireNextImageKHR)next_device_proc(*device, "vkAcquireNextImageKHR");
        next_present = (PFN_vkQueuePresentKHR)next_device_proc(*device, "vkQueuePresentKHR");
    }
    return made;
}

#define ANSWER(known, function) \
    if (!strcmp(name, known)) return (PFN_vkVoidFunction)function

VKAPI_ATTR PFN_vkVoidFunction VKAPI_CALL withhold_device_proc(VkDevice device, const char *name) {
    ANSWER("vkGetDeviceProcAddr", withhold_device_proc);
    if (next_acquire) ANSWER("vkAcquireNextImageKHR", acquire);
    if (next_present) ANSWER("vkQueuePresentKHR", present);
    return next_device_proc(device, name);
}

VKAPI_ATTR PFN_vkVoidFunction VKAPI_CALL withhold_instance_proc(VkInstance instance, const char *name) {
    ANSWER("vkGetInstanceProcAddr", withhold_instance_proc);
    ANSWER("vkGetDeviceProcAddr", withhold_device_proc);
    ANSWER("vkCreateInstance", create_instance);
    ANSWER("vkCreateDevice", create_device);
    return next_instance_proc ? next_instance_proc(instance, name) : NULL;
}
