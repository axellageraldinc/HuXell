// HuXell read-only Vulkan stopwatch layer.
// Intercepts only vkQueuePresentKHR and records a CLOCK_MONOTONIC timestamp
// into lock-free shared memory. Never allocates GPU memory, never touches
// swapchain images, never draws. Any failure to open shm = silent no-op.

#define VK_NO_PROTOTYPES
#define _GNU_SOURCE
#include <vulkan/vulkan.h>
#include <stdbool.h>
#include <pthread.h>
#include <time.h>
#include <fcntl.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <unistd.h>
#include <stdint.h>
#include <string.h>
#include <stdlib.h>

#define RING_CAPACITY 4096
#define SHM_MAGIC 0x4855584Cu /* "HUXL" */
#define SHM_VERSION 2

typedef struct FrameShm {
    uint32_t magic;
    uint32_t version;
    uint32_t active_pid;
    uint32_t pc_latency_us;  // 0 when unavailable
    uint64_t write_idx;      // updated with release store by writer
    uint64_t last_present_ns;
    uint64_t timestamps_ns[RING_CAPACITY];
} FrameShm;

static PFN_vkGetInstanceProcAddr g_next_gipa = NULL;
static PFN_vkGetDeviceProcAddr   g_next_gdpa = NULL;
static PFN_vkQueuePresentKHR     g_next_present = NULL;
static VkInstance                g_instance = VK_NULL_HANDLE;
static VkDevice                  g_device = VK_NULL_HANDLE;
static bool                      g_low_latency_ext_enabled = false;
static PFN_vkGetLatencyTimingsNV g_vkGetLatencyTimingsNV = NULL;
static uint64_t                  g_last_latency_query_ns = 0;

static FrameShm *g_shm = NULL;
static pthread_once_t g_shm_once = PTHREAD_ONCE_INIT;

static uint64_t now_ns(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000000000ull + (uint64_t)ts.tv_nsec;
}

static void init_shm(void) {
    int fd = shm_open("/huxell-frames", O_CREAT | O_RDWR | O_CLOEXEC, 0666);
    if (fd < 0) return; // silent no-op
    if (ftruncate(fd, (off_t)sizeof(FrameShm)) != 0) {
        close(fd);
        return;
    }
    // Best-effort permissions so any user-session process can read.
    chmod("/dev/shm/huxell-frames", 0666);
    void *p = mmap(NULL, sizeof(FrameShm), PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    close(fd);
    if (p == MAP_FAILED) return;
    FrameShm *shm = (FrameShm *)p;
    // Only initialize header once; concurrent creators see the same values.
    uint32_t expected = 0;
    if (__atomic_compare_exchange_n(&shm->magic, &expected, SHM_MAGIC, false,
                                    __ATOMIC_RELAXED, __ATOMIC_RELAXED)) {
        shm->version = SHM_VERSION;
        shm->active_pid = (uint32_t)getpid();
        shm->pc_latency_us = 0;
        shm->write_idx = 0;
        shm->last_present_ns = 0;
    } else if (__atomic_load_n(&shm->version, __ATOMIC_RELAXED) != SHM_VERSION) {
        __atomic_store_n(&shm->pc_latency_us, 0, __ATOMIC_RELAXED);
        __atomic_store_n(&shm->version, SHM_VERSION, __ATOMIC_RELEASE);
    }
    g_shm = shm;
}

static void record_present(void) {
    pthread_once(&g_shm_once, init_shm);
    FrameShm *shm = g_shm;
    if (!shm || shm->magic != SHM_MAGIC) return;
    uint64_t ts = now_ns();
    uint64_t idx = __atomic_load_n(&shm->write_idx, __ATOMIC_RELAXED);
    shm->timestamps_ns[idx & (RING_CAPACITY - 1)] = ts;
    __atomic_store_n(&shm->write_idx, idx + 1, __ATOMIC_RELEASE);
    __atomic_store_n(&shm->last_present_ns, ts, __ATOMIC_RELEASE);
}

// ---- Hooked entry point ----

static void record_latency(VkQueue queue, const VkPresentInfoKHR *pPresentInfo, uint64_t ts_ns) {
    (void)queue;
    if (!g_low_latency_ext_enabled || !g_vkGetLatencyTimingsNV || g_device == VK_NULL_HANDLE)
        return;
    if (!pPresentInfo || pPresentInfo->swapchainCount == 0 || !pPresentInfo->pSwapchains)
        return;
    // Throttle to ~4 Hz (250 ms) to keep overhead negligible.
    uint64_t last = __atomic_load_n(&g_last_latency_query_ns, __ATOMIC_RELAXED);
    if (ts_ns - last < 250000000ull)
        return;
    __atomic_store_n(&g_last_latency_query_ns, ts_ns, __ATOMIC_RELAXED);

    FrameShm *shm = g_shm;
    if (!shm || shm->magic != SHM_MAGIC)
        return;

    VkLatencyTimingsFrameReportNV reports[64];
    VkGetLatencyMarkerInfoNV info;
    memset(&info, 0, sizeof(info));
    info.sType = VK_STRUCTURE_TYPE_GET_LATENCY_MARKER_INFO_NV;
    info.timingCount = 64;
    info.pTimings = reports;

    g_vkGetLatencyTimingsNV(g_device, pPresentInfo->pSwapchains[0], &info);

    uint32_t latency_us = 0;
    if (info.timingCount > 0) {
        uint32_t count = info.timingCount > 64 ? 64 : info.timingCount;
        for (uint32_t i = count; i > 0; --i) {
            const VkLatencyTimingsFrameReportNV *r = &reports[i - 1];
            uint64_t start_us = r->inputSampleTimeUs
                                    ? r->inputSampleTimeUs
                                    : (r->simStartTimeUs ? r->simStartTimeUs
                                                         : r->renderSubmitStartTimeUs);
            if (start_us > 0 && r->presentEndTimeUs > start_us) {
                uint64_t delta_us = r->presentEndTimeUs - start_us;
                if (delta_us <= 10000000ull) {
                    latency_us = (uint32_t)delta_us;
                    break;
                }
            }
        }
    }
    __atomic_store_n(&shm->pc_latency_us, latency_us, __ATOMIC_RELEASE);
}

static VKAPI_ATTR VkResult VKAPI_CALL huxell_QueuePresentKHR(
    VkQueue queue, const VkPresentInfoKHR *pPresentInfo) {
    record_present();
    if (g_low_latency_ext_enabled && g_shm) {
        record_latency(queue, pPresentInfo, __atomic_load_n(&g_shm->last_present_ns, __ATOMIC_RELAXED));
    }
    return g_next_present(queue, pPresentInfo); // pass through untouched
}

#include <vulkan/vk_layer.h>

// ---- Instance chain: intercept create/destroy to wire next-layer dispatch ----

static VKAPI_ATTR VkResult VKAPI_CALL huxell_CreateInstance(
    const VkInstanceCreateInfo *pCreateInfo,
    const VkAllocationCallbacks *pAllocator,
    VkInstance *pInstance) {
    // Resolve the next vkGetInstanceProcAddr from the loader's chained info
    // (first call: g_next_gipa was set by the loader before vkCreateInstance).
    VkLayerInstanceCreateInfo *chain_info = (VkLayerInstanceCreateInfo *)pCreateInfo->pNext;
    while (chain_info && !(chain_info->sType == VK_STRUCTURE_TYPE_LOADER_INSTANCE_CREATE_INFO &&
                           chain_info->function == VK_LAYER_LINK_INFO)) {
        chain_info = (VkLayerInstanceCreateInfo *)chain_info->pNext;
    }
    if (chain_info && chain_info->function == VK_LAYER_LINK_INFO && chain_info->u.pLayerInfo) {
        g_next_gipa = chain_info->u.pLayerInfo->pfnNextGetInstanceProcAddr;
        chain_info->u.pLayerInfo = chain_info->u.pLayerInfo->pNext;
    }
    PFN_vkCreateInstance next_create = (PFN_vkCreateInstance)g_next_gipa(NULL, "vkCreateInstance");
    if (!next_create) return VK_ERROR_INITIALIZATION_FAILED;
    VkResult res = next_create(pCreateInfo, pAllocator, pInstance);
    if (res == VK_SUCCESS && pInstance) {
        g_instance = *pInstance;
    }
    return res;
}

static VKAPI_ATTR void VKAPI_CALL huxell_DestroyInstance(VkInstance instance, const VkAllocationCallbacks *pAllocator) {
    PFN_vkDestroyInstance next = (PFN_vkDestroyInstance)g_next_gipa(instance, "vkDestroyInstance");
    if (next) next(instance, pAllocator);
}

static VKAPI_ATTR VkResult VKAPI_CALL huxell_CreateDevice(
    VkPhysicalDevice physicalDevice,
    const VkDeviceCreateInfo *pCreateInfo,
    const VkAllocationCallbacks *pAllocator,
    VkDevice *pDevice) {
    VkLayerDeviceCreateInfo *chain_info = (VkLayerDeviceCreateInfo *)pCreateInfo->pNext;
    while (chain_info && !(chain_info->sType == VK_STRUCTURE_TYPE_LOADER_DEVICE_CREATE_INFO &&
                           chain_info->function == VK_LAYER_LINK_INFO)) {
        chain_info = (VkLayerDeviceCreateInfo *)chain_info->pNext;
    }
    if (chain_info && chain_info->function == VK_LAYER_LINK_INFO && chain_info->u.pLayerInfo) {
        g_next_gdpa = chain_info->u.pLayerInfo->pfnNextGetDeviceProcAddr;
        g_next_gipa = chain_info->u.pLayerInfo->pfnNextGetInstanceProcAddr;
        chain_info->u.pLayerInfo = chain_info->u.pLayerInfo->pNext;
    }
    PFN_vkCreateDevice next_create = (PFN_vkCreateDevice)g_next_gipa(g_instance, "vkCreateDevice");
    if (!next_create) {
        next_create = (PFN_vkCreateDevice)g_next_gipa(NULL, "vkCreateDevice");
    }
    if (!next_create) return VK_ERROR_INITIALIZATION_FAILED;
    bool ll2 = false;
    if (pCreateInfo && pCreateInfo->ppEnabledExtensionNames) {
        for (uint32_t i = 0; i < pCreateInfo->enabledExtensionCount; ++i) {
            if (pCreateInfo->ppEnabledExtensionNames[i] &&
                strcmp(pCreateInfo->ppEnabledExtensionNames[i], VK_NV_LOW_LATENCY_2_EXTENSION_NAME) == 0) {
                ll2 = true;
                break;
            }
        }
    }
    VkResult res = next_create(physicalDevice, pCreateInfo, pAllocator, pDevice);
    if (res == VK_SUCCESS && pDevice) {
        g_device = *pDevice;
        g_low_latency_ext_enabled = ll2;
        if (ll2 && g_next_gdpa) {
            g_vkGetLatencyTimingsNV = (PFN_vkGetLatencyTimingsNV)g_next_gdpa(*pDevice, "vkGetLatencyTimingsNV");
        } else {
            g_vkGetLatencyTimingsNV = NULL;
        }
    }
    return res;
}

static VKAPI_ATTR void VKAPI_CALL huxell_DestroyDevice(VkDevice device, const VkAllocationCallbacks *pAllocator) {
    PFN_vkDestroyDevice next = (PFN_vkDestroyDevice)g_next_gdpa(device, "vkDestroyDevice");
    if (next) next(device, pAllocator);
}

// ---- Device-level dispatch ----

static VKAPI_ATTR PFN_vkVoidFunction VKAPI_CALL huxell_GetDeviceProcAddr(VkDevice device, const char *name);

static VKAPI_ATTR PFN_vkVoidFunction VKAPI_CALL huxell_GetInstanceProcAddr(VkInstance instance, const char *name);

static VKAPI_ATTR PFN_vkVoidFunction VKAPI_CALL huxell_GetDeviceProcAddr(VkDevice device, const char *name) {
    if (strcmp(name, "vkGetDeviceProcAddr") == 0)
        return (PFN_vkVoidFunction)huxell_GetDeviceProcAddr;
    if (strcmp(name, "vkDestroyDevice") == 0)
        return (PFN_vkVoidFunction)huxell_DestroyDevice;
    if (strcmp(name, "vkQueuePresentKHR") == 0) {
        PFN_vkVoidFunction next = g_next_gdpa(device, "vkQueuePresentKHR");
        if (!next) return NULL;
        g_next_present = (PFN_vkQueuePresentKHR)next;
        return (PFN_vkVoidFunction)huxell_QueuePresentKHR;
    }
    return g_next_gdpa(device, name);
}

static VKAPI_ATTR PFN_vkVoidFunction VKAPI_CALL huxell_GetInstanceProcAddr(VkInstance instance, const char *name) {
    if (strcmp(name, "vkGetInstanceProcAddr") == 0)
        return (PFN_vkVoidFunction)huxell_GetInstanceProcAddr;
    if (strcmp(name, "vkGetDeviceProcAddr") == 0)
        return (PFN_vkVoidFunction)huxell_GetDeviceProcAddr;
    if (strcmp(name, "vkCreateInstance") == 0)
        return (PFN_vkVoidFunction)huxell_CreateInstance;
    if (strcmp(name, "vkDestroyInstance") == 0)
        return (PFN_vkVoidFunction)huxell_DestroyInstance;
    if (strcmp(name, "vkCreateDevice") == 0)
        return (PFN_vkVoidFunction)huxell_CreateDevice;
    if (!g_next_gipa) return NULL;
    if (strcmp(name, "vkQueuePresentKHR") == 0) {
        PFN_vkVoidFunction next = g_next_gipa(instance, "vkQueuePresentKHR");
        if (!next) return NULL;
        g_next_present = (PFN_vkQueuePresentKHR)next;
        return (PFN_vkVoidFunction)huxell_QueuePresentKHR;
    }
    return g_next_gipa(instance, name);
}

// ---- Layer negotiation ----

VKAPI_ATTR VkResult VKAPI_CALL huxell_vkNegotiateLoaderLayerInterfaceVersion(VkNegotiateLayerInterface *pVersionStruct) {
    if (pVersionStruct && pVersionStruct->loaderLayerInterfaceVersion >= 1) {
        pVersionStruct->pfnGetInstanceProcAddr = huxell_GetInstanceProcAddr;
        pVersionStruct->pfnGetDeviceProcAddr = huxell_GetDeviceProcAddr;
    }
    if (pVersionStruct) {
        pVersionStruct->loaderLayerInterfaceVersion = 2;
    }
    return VK_SUCCESS;
}
