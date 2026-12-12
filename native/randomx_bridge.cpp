#include <algorithm>
#include <cstddef>
#include <cstdint>
#include <new>
#include <thread>
#include <vector>

#include "randomx.h"

struct SleepPandaRandomXContext {
    randomx_cache* cache;
    randomx_dataset* dataset;
    randomx_vm* vm;
    bool fast_mode;
};

// RandomX explicitly permits concurrent initialization of non-overlapping
// dataset item ranges. Keep the worker count bounded to avoid oversubscribing
// small machines; fall back to the upstream serial path if thread creation
// fails for any reason.
static void sleeppanda_randomx_init_dataset(randomx_dataset* dataset, randomx_cache* cache) {
    const unsigned long item_count = randomx_dataset_item_count();
    const unsigned int detected = std::thread::hardware_concurrency();
    const unsigned int worker_count = std::min<unsigned int>(
        detected == 0 ? 1 : detected, 8
    );

    if (worker_count <= 1 || item_count < worker_count) {
        randomx_init_dataset(dataset, cache, 0, item_count);
        return;
    }

    std::vector<std::thread> workers;
    try {
        workers.reserve(worker_count);
        const unsigned long items_per_worker = item_count / worker_count;
        const unsigned long remainder = item_count % worker_count;
        unsigned long start = 0;
        for (unsigned int i = 0; i < worker_count; ++i) {
            const unsigned long count = items_per_worker + (i < remainder ? 1UL : 0UL);
            workers.emplace_back([dataset, cache, start, count]() {
                randomx_init_dataset(dataset, cache, start, count);
            });
            start += count;
        }
    } catch (...) {
        for (std::size_t i = 0; i < workers.size(); ++i) {
            if (workers[i].joinable()) {
                workers[i].join();
            }
        }
        randomx_init_dataset(dataset, cache, 0, item_count);
        return;
    }

    for (std::size_t i = 0; i < workers.size(); ++i) {
        workers[i].join();
    }
}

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
        sleeppanda_randomx_init_dataset(context->dataset, context->cache);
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
        sleeppanda_randomx_init_dataset(context->dataset, context->cache);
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
