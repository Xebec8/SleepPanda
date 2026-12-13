#include <algorithm>
#include <chrono>
#include <cstddef>
#include <cstdlib>
#include <iostream>
#include <string>
#include <thread>
#include <vector>

#include "randomx.h"

static void initialize_parallel(randomx_dataset* dataset, randomx_cache* cache,
                                unsigned int worker_count) {
    const unsigned long total = randomx_dataset_item_count();
    worker_count = std::max(1U, std::min(worker_count, 8U));
    if (worker_count == 1) {
        randomx_init_dataset(dataset, cache, 0, total);
        return;
    }

    std::vector<std::thread> workers;
    workers.reserve(worker_count);
    const unsigned long base = total / worker_count;
    const unsigned long extra = total % worker_count;
    unsigned long start = 0;
    for (unsigned int i = 0; i < worker_count; ++i) {
        const unsigned long count = base + (i < extra ? 1UL : 0UL);
        workers.emplace_back([=]() {
            randomx_init_dataset(dataset, cache, start, count);
        });
        start += count;
    }
    for (std::size_t i = 0; i < workers.size(); ++i) {
        workers[i].join();
    }
}

template <typename Fn>
static double measure_seconds(Fn fn) {
    const std::chrono::steady_clock::time_point begin =
        std::chrono::steady_clock::now();
    fn();
    const std::chrono::steady_clock::time_point end =
        std::chrono::steady_clock::now();
    return std::chrono::duration<double>(end - begin).count();
}

int main(int argc, char** argv) {
    const bool sweep = argc > 1 && std::string(argv[1]) == "--sweep";
    const unsigned int detected = std::thread::hardware_concurrency();
    const unsigned int workers = argc > 1 && !sweep
        ? static_cast<unsigned int>(std::max(1, std::atoi(argv[1])))
        : std::min(detected == 0 ? 1U : detected, 8U);
    if (!sweep && workers > 8) {
        std::cerr << "worker count must be between 1 and 8\n";
        return 2;
    }

    const char key[] = "SleepPanda RandomX dataset benchmark";
    randomx_cache* cache = randomx_alloc_cache(RANDOMX_FLAG_DEFAULT);
    if (cache == nullptr) {
        std::cerr << "unable to allocate RandomX cache\n";
        return 1;
    }
    randomx_init_cache(cache, key, sizeof(key) - 1);

    randomx_dataset* dataset = randomx_alloc_dataset(RANDOMX_FLAG_DEFAULT);
    if (dataset == nullptr) {
        std::cerr << "unable to allocate full RandomX dataset (~2.1 GiB)\n";
        randomx_release_cache(cache);
        return 1;
    }

    const double serial = measure_seconds([&]() {
        randomx_init_dataset(dataset, cache, 0, randomx_dataset_item_count());
    });

    std::cout << "dataset items: " << randomx_dataset_item_count() << "\n"
              << "serial seconds: " << serial << "\n";
    if (sweep) {
        std::cout << "mode: sequential worker sweep (same runner)\n";
        for (unsigned int count = 1; count <= 8; ++count) {
            const double parallel = measure_seconds([&]() {
                initialize_parallel(dataset, cache, count);
            });
            std::cout << "parallel workers: " << count << "\n"
                      << "parallel seconds: " << parallel << "\n"
                      << "speedup: " << (parallel > 0.0 ? serial / parallel : 0.0)
                      << "x\n";
        }
    } else {
        const double parallel = measure_seconds([&]() {
            initialize_parallel(dataset, cache, workers);
        });
        std::cout << "parallel workers: " << workers << "\n"
                  << "parallel seconds: " << parallel << "\n"
                  << "speedup: " << (parallel > 0.0 ? serial / parallel : 0.0)
                  << "x\n";
    }

    randomx_release_dataset(dataset);
    randomx_release_cache(cache);
    return 0;
}
