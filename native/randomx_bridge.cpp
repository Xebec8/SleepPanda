#include <cstddef>
#include <cstdint>
#include <new>

#include "randomx.h"

struct SleepPandaRandomXContext {
    randomx_cache* cache;
    randomx_dataset* dataset;
    randomx_vm* vm;
    bool fast_mode;
};

extern "C" {

static void* sleeppanda_randomx_create_mode(const void* key, std::size_t key_size, bool fast_mode) {
    if (key == nullptr || key_size == 0 || key_size > 60) {
        return nullptr;
    }

    SleepPandaRandomXContext* context =
        new (std::nothrow) SleepPandaRandomXContext{nullptr, nullptr, nullptr, fast_mode};
    if (context == nullptr) {
        return nullptr;
    }

    int flags = static_cast<int>(randomx_get_flags());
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
    if (fast_mode) {
        // Full RandomX dataset allocation is approximately 2.1 GiB.
        // Do not silently fall back to light mode if allocation fails.
        context->dataset = randomx_alloc_dataset(RANDOMX_FLAG_DEFAULT);
        if (context->dataset == nullptr) {
            randomx_release_cache(context->cache);
            delete context;
            return nullptr;
        }
        randomx_init_dataset(
            context->dataset, context->cache, 0, randomx_dataset_item_count()
        );
    }

    int vm_flags = flags & (
        static_cast<int>(RANDOMX_FLAG_LARGE_PAGES) |
        static_cast<int>(RANDOMX_FLAG_HARD_AES) |
        static_cast<int>(RANDOMX_FLAG_JIT) |
        static_cast<int>(RANDOMX_FLAG_SECURE) |
        static_cast<int>(RANDOMX_FLAG_V2)
    );
    if (fast_mode) {
        vm_flags |= static_cast<int>(RANDOMX_FLAG_FULL_MEM);
    }
    context->vm = randomx_create_vm(
        static_cast<randomx_flags>(vm_flags),
        fast_mode ? nullptr : context->cache,
        fast_mode ? context->dataset : nullptr
    );
    if (context->vm == nullptr) {
        if (context->dataset != nullptr) {
            randomx_release_dataset(context->dataset);
        }
        randomx_release_cache(context->cache);
        delete context;
        return nullptr;
    }
    return context;
}

void* sleeppanda_randomx_create(const void* key, std::size_t key_size) {
    return sleeppanda_randomx_create_mode(key, key_size, false);
}

void* sleeppanda_randomx_create_fast(const void* key, std::size_t key_size) {
    return sleeppanda_randomx_create_mode(key, key_size, true);
}

bool sleeppanda_randomx_rekey(void* opaque, const void* key, std::size_t key_size) {
    if (opaque == nullptr || key == nullptr || key_size == 0 || key_size > 60) {
        return false;
    }
    SleepPandaRandomXContext* context = static_cast<SleepPandaRandomXContext*>(opaque);
    randomx_init_cache(context->cache, key, key_size);
    if (context->fast_mode) {
        randomx_init_dataset(
            context->dataset, context->cache, 0, randomx_dataset_item_count()
        );
        randomx_vm_set_dataset(context->vm, context->dataset);
    } else {
        randomx_vm_set_cache(context->vm, context->cache);
    }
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
    if (context->dataset != nullptr) {
        randomx_release_dataset(context->dataset);
    }
    randomx_release_cache(context->cache);
    delete context;
}

}
