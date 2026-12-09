#include <cstddef>
#include <cstdint>
#include <new>

#include "randomx.h"

struct SleepPandaRandomXContext {
    randomx_cache* cache;
    randomx_vm* vm;
};

extern "C" {

void* sleeppanda_randomx_create(const void* key, std::size_t key_size) {
    if (key == nullptr || key_size == 0 || key_size > 60) {
        return nullptr;
    }

    SleepPandaRandomXContext* context = new (std::nothrow) SleepPandaRandomXContext{nullptr, nullptr};
    if (context == nullptr) {
        return nullptr;
    }

    // Use the machine's recommended CPU flags, explicitly selecting RandomX v2.
    // Full-memory mode is intentionally not enabled: consensus nodes validate
    // with the light cache; miner-side fast mode can be added separately.
    int flags = static_cast<int>(randomx_get_flags());
    flags &= ~static_cast<int>(RANDOMX_FLAG_FULL_MEM);
    flags |= static_cast<int>(RANDOMX_FLAG_V2);

    context->cache = randomx_alloc_cache(static_cast<randomx_flags>(flags & (
        static_cast<int>(RANDOMX_FLAG_LARGE_PAGES) |
        static_cast<int>(RANDOMX_FLAG_JIT) |
        static_cast<int>(RANDOMX_FLAG_ARGON2)
    )));
    if (context->cache == nullptr) {
        delete context;
        return nullptr;
    }

    randomx_init_cache(context->cache, key, key_size);
    const int vm_flags = flags & (
        static_cast<int>(RANDOMX_FLAG_LARGE_PAGES) |
        static_cast<int>(RANDOMX_FLAG_HARD_AES) |
        static_cast<int>(RANDOMX_FLAG_JIT) |
        static_cast<int>(RANDOMX_FLAG_SECURE) |
        static_cast<int>(RANDOMX_FLAG_V2)
    );
    context->vm = randomx_create_vm(static_cast<randomx_flags>(vm_flags), context->cache, nullptr);
    if (context->vm == nullptr) {
        randomx_release_cache(context->cache);
        delete context;
        return nullptr;
    }

    return context;
}

bool sleeppanda_randomx_rekey(void* opaque, const void* key, std::size_t key_size) {
    if (opaque == nullptr || key == nullptr || key_size == 0 || key_size > 60) {
        return false;
    }
    SleepPandaRandomXContext* context = static_cast<SleepPandaRandomXContext*>(opaque);
    randomx_init_cache(context->cache, key, key_size);
    randomx_vm_set_cache(context->vm, context->cache);
    return true;
}

bool sleeppanda_randomx_hash(void* opaque, const void* input, std::size_t input_size, void* output) {
    if (opaque == nullptr || input == nullptr || input_size == 0 || output == nullptr) {
        return false;
    }
    SleepPandaRandomXContext* context = static_cast<SleepPandaRandomXContext*>(opaque);
    randomx_calculate_hash(context->vm, input, input_size, output);
    return true;
}

void sleeppanda_randomx_destroy(void* opaque) {
    if (opaque == nullptr) {
        return;
    }
    SleepPandaRandomXContext* context = static_cast<SleepPandaRandomXContext*>(opaque);
    randomx_destroy_vm(context->vm);
    randomx_release_cache(context->cache);
    delete context;
}

}
