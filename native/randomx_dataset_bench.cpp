#include <algorithm>
#include <atomic>
#include <chrono>
#include <cstdint>
#include <cstdlib>
#include <iostream>
#include <thread>
#include <vector>

#include "randomx.h"

static void initialize_dataset(randomx_dataset* dataset, randomx_cache* cache) {
    const unsigned long total = randomx_dataset_item_count();
    const unsigned int detected = std::thread::hardware_concurrency();
    const unsigned int workers = std::max(1U, std::min(detected == 0 ? 1U : detected, 8U));
    std::vector<std::thread> threads;
    const unsigned long base = total / workers;
    const unsigned long extra = total % workers;
    unsigned long start = 0;
    for (unsigned int i = 0; i < workers; ++i) {
        const unsigned long count = base + (i < extra ? 1UL : 0UL);
        threads.emplace_back([=]() { randomx_init_dataset(dataset, cache, start, count); });
        start += count;
    }
    for (std::size_t i = 0; i < threads.size(); ++i) threads[i].join();
}

static bool run_sample(randomx_dataset* dataset, unsigned int workers,
                       unsigned int seconds, double& hashes_per_second) {
    const int supported = static_cast<int>(randomx_get_flags());
    const int vm_flags = (supported & (
        static_cast<int>(RANDOMX_FLAG_LARGE_PAGES) |
        static_cast<int>(RANDOMX_FLAG_HARD_AES) |
        static_cast<int>(RANDOMX_FLAG_JIT) |
        static_cast<int>(RANDOMX_FLAG_SECURE)
    )) | static_cast<int>(RANDOMX_FLAG_V2) |
        static_cast<int>(RANDOMX_FLAG_FULL_MEM);

    std::vector<randomx_vm*> vms(workers, nullptr);
    for (unsigned int i = 0; i < workers; ++i) {
        vms[i] = randomx_create_vm(static_cast<randomx_flags>(vm_flags), nullptr, dataset);
        if (vms[i] == nullptr) {
            for (unsigned int j = 0; j < i; ++j) randomx_destroy_vm(vms[j]);
            std::cerr << "unable to create full-memory RandomX VM for worker " << i << "\n";
            return false;
        }
    }

    std::atomic<bool> start(false);
    std::atomic<bool> stop(false);
    std::vector<uint64_t> counts(workers, 0);
    std::vector<std::thread> threads;
    threads.reserve(workers);

    for (unsigned int i = 0; i < workers; ++i) {
        threads.emplace_back([&, i]() {
            uint8_t input[116] = {};
            input[0] = 1; // canonical v1 header version; remaining fields are benchmark data
            // Give each worker a distinct deterministic header field as well as a nonce
            // sequence, avoiding identical work across threads.
            input[4] = static_cast<uint8_t>(i);
            input[5] = static_cast<uint8_t>(i >> 8);
            uint64_t nonce = 0;
            uint8_t output[32];
            while (!start.load(std::memory_order_acquire)) std::this_thread::yield();
            while (!stop.load(std::memory_order_relaxed)) {
                for (unsigned int b = 0; b < 8; ++b)
                    input[108 + b] = static_cast<uint8_t>(nonce >> (8 * b));
                randomx_calculate_hash(vms[i], input, sizeof(input), output);
                ++nonce;
                ++counts[i];
            }
        });
    }

    const std::chrono::steady_clock::time_point begin = std::chrono::steady_clock::now();
    start.store(true, std::memory_order_release);
    std::this_thread::sleep_for(std::chrono::seconds(seconds));
    stop.store(true, std::memory_order_relaxed);
    for (std::size_t i = 0; i < threads.size(); ++i) threads[i].join();
    const std::chrono::steady_clock::time_point end = std::chrono::steady_clock::now();

    uint64_t total = 0;
    for (unsigned int i = 0; i < workers; ++i) {
        total += counts[i];
        randomx_destroy_vm(vms[i]);
    }
    const double elapsed = std::chrono::duration<double>(end - begin).count();
    hashes_per_second = elapsed > 0.0 ? static_cast<double>(total) / elapsed : 0.0;
    std::cout << "workers: " << workers << ", hashes: " << total
              << ", elapsed_seconds: " << elapsed
              << ", hashes_per_second: " << hashes_per_second << "\n";
    return total > 0;
}

int main(int argc, char** argv) {
    const unsigned int seconds = argc > 1 ? static_cast<unsigned int>(std::max(1, std::atoi(argv[1]))) : 10U;
    const unsigned int samples = argc > 2 ? static_cast<unsigned int>(std::max(1, std::atoi(argv[2]))) : 5U;
    const unsigned int detected = std::thread::hardware_concurrency();
    const unsigned int max_workers = std::max(1U, std::min(detected == 0 ? 1U : detected, 32U));

    std::cout << "benchmark: RandomX v2 full-memory sustained header hashing\n"
              << "header_bytes: 116\n"
              << "hardware_threads_detected: " << detected << "\n"
              << "dataset_bytes_approx: 2147483648\n"
              << "seconds_per_sample: " << seconds << "\n"
              << "samples_per_worker_count: " << samples << "\n";

    const char key[] = "SleepPanda RandomX throughput benchmark key";
    const int cache_flags = static_cast<int>(randomx_get_flags()) & (
        static_cast<int>(RANDOMX_FLAG_LARGE_PAGES) |
        static_cast<int>(RANDOMX_FLAG_JIT) |
        static_cast<int>(RANDOMX_FLAG_ARGON2)
    );
    randomx_cache* cache = randomx_alloc_cache(static_cast<randomx_flags>(cache_flags));
    if (cache == nullptr) {
        std::cerr << "unable to allocate RandomX cache\n";
        return 1;
    }
    randomx_init_cache(cache, key, sizeof(key) - 1);
    randomx_dataset* dataset = randomx_alloc_dataset(RANDOMX_FLAG_DEFAULT);
    if (dataset == nullptr) {
        std::cerr << "unable to allocate full RandomX dataset; no light-mode fallback is permitted\n";
        randomx_release_cache(cache);
        return 1;
    }

    const std::chrono::steady_clock::time_point init_begin = std::chrono::steady_clock::now();
    initialize_dataset(dataset, cache);
    const double init_seconds = std::chrono::duration<double>(
        std::chrono::steady_clock::now() - init_begin).count();
    std::cout << "dataset_initialization_seconds: " << init_seconds << "\n";

    bool ok = true;
    for (unsigned int workers = 1; workers <= max_workers; ++workers) {
        double warmup_rate = 0.0;
        std::cout << "warmup ";
        if (!run_sample(dataset, workers, 2, warmup_rate)) { ok = false; break; }
        for (unsigned int sample = 1; sample <= samples; ++sample) {
            std::cout << "sample: " << sample << " ";
            if (!run_sample(dataset, workers, seconds, warmup_rate)) { ok = false; break; }
        }
        if (!ok) break;
    }

    randomx_release_dataset(dataset);
    randomx_release_cache(cache);
    return ok ? 0 : 1;
}
