#include <cstdint>
#include <iostream>
#include <string>
#include <vector>

#include "randomx.h"

static bool decode_hex(const std::string& text, std::vector<uint8_t>& output) {
    if ((text.size() % 2) != 0) return false;
    output.clear();
    output.reserve(text.size() / 2);
    const auto nibble = [](char c) -> int {
        if (c >= '0' && c <= '9') return c - '0';
        if (c >= 'a' && c <= 'f') return c - 'a' + 10;
        if (c >= 'A' && c <= 'F') return c - 'A' + 10;
        return -1;
    };
    for (std::size_t i = 0; i < text.size(); i += 2) {
        const int high = nibble(text[i]);
        const int low = nibble(text[i + 1]);
        if (high < 0 || low < 0) return false;
        output.push_back(static_cast<uint8_t>((high << 4) | low));
    }
    return true;
}

static std::string encode_hex(const uint8_t* bytes, std::size_t length) {
    static const char digits[] = "0123456789abcdef";
    std::string result;
    result.reserve(length * 2);
    for (std::size_t i = 0; i < length; ++i) {
        result.push_back(digits[bytes[i] >> 4]);
        result.push_back(digits[bytes[i] & 0x0f]);
    }
    return result;
}

int main(int argc, char** argv) {
    if (argc != 3) {
        std::cerr << "usage: randomx_hash_vector <key-hex> <116-byte-header-hex>\n";
        return 2;
    }

    std::vector<uint8_t> key;
    std::vector<uint8_t> input;
    if (!decode_hex(argv[1], key) || key.empty() || key.size() > 60) {
        std::cerr << "invalid RandomX key hex or key length\n";
        return 2;
    }
    if (!decode_hex(argv[2], input) || input.size() != 116) {
        std::cerr << "header must be exactly 116 bytes of hex\n";
        return 2;
    }

    const int supported = static_cast<int>(randomx_get_flags());
    const int cache_flags = supported & (
        static_cast<int>(RANDOMX_FLAG_LARGE_PAGES) |
        static_cast<int>(RANDOMX_FLAG_JIT) |
        static_cast<int>(RANDOMX_FLAG_ARGON2)
    );
    const int vm_flags = (supported & (
        static_cast<int>(RANDOMX_FLAG_LARGE_PAGES) |
        static_cast<int>(RANDOMX_FLAG_HARD_AES) |
        static_cast<int>(RANDOMX_FLAG_JIT) |
        static_cast<int>(RANDOMX_FLAG_SECURE)
    )) | static_cast<int>(RANDOMX_FLAG_V2);

    randomx_cache* cache = randomx_alloc_cache(static_cast<randomx_flags>(cache_flags));
    if (cache == nullptr) {
        std::cerr << "RandomX cache allocation failed\n";
        return 1;
    }
    randomx_init_cache(cache, key.data(), key.size());
    randomx_vm* vm = randomx_create_vm(
        static_cast<randomx_flags>(vm_flags), cache, nullptr
    );
    if (vm == nullptr) {
        randomx_release_cache(cache);
        std::cerr << "RandomX VM initialization failed\n";
        return 1;
    }

    uint8_t digest[32] = {};
    randomx_calculate_hash(vm, input.data(), input.size(), digest);
    std::cout << encode_hex(digest, sizeof(digest)) << "\n";

    randomx_destroy_vm(vm);
    randomx_release_cache(cache);
    return 0;
}
