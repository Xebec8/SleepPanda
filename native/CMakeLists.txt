cmake_minimum_required(VERSION 3.15)
project(SleepPandaRandomX LANGUAGES C CXX)

# Match Rust's MSVC dynamic CRT (/MD) in every CMake configuration.
# Cargo's test binaries use the release CRT even for debug builds.
if(MSVC)
    set(CMAKE_MSVC_RUNTIME_LIBRARY "MultiThreadedDLL")
endif()

find_package(Threads REQUIRED)

include(FetchContent)
FetchContent_Declare(
    randomx
    GIT_REPOSITORY https://github.com/tevador/RandomX.git
    GIT_TAG aaafe71322df6602c21a5c72937ac284724ae561
    GIT_SHALLOW FALSE
)
FetchContent_GetProperties(randomx)
if(NOT randomx_POPULATED)
    FetchContent_Populate(randomx)
endif()

# Exclude RandomX's benchmark and test executables from the default build.
add_subdirectory(${randomx_SOURCE_DIR} ${randomx_BINARY_DIR} EXCLUDE_FROM_ALL)

add_library(sleeppanda_randomx STATIC randomx_bridge.cpp)
target_include_directories(sleeppanda_randomx PRIVATE ${randomx_SOURCE_DIR}/src)
target_link_libraries(sleeppanda_randomx PRIVATE randomx Threads::Threads)
set_target_properties(sleeppanda_randomx PROPERTIES
    POSITION_INDEPENDENT_CODE ON
    CXX_STANDARD 11
    CXX_STANDARD_REQUIRED ON
)

option(SLEEPPANDA_BUILD_BENCHMARKS "Build opt-in native benchmarks" OFF)
if(SLEEPPANDA_BUILD_BENCHMARKS)
    add_executable(randomx_hash_vector randomx_hash_vector.cpp)
    target_include_directories(randomx_hash_vector PRIVATE ${randomx_SOURCE_DIR}/src)
    target_link_libraries(randomx_hash_vector PRIVATE randomx Threads::Threads)
    set_target_properties(randomx_hash_vector PROPERTIES
        CXX_STANDARD 11
        CXX_STANDARD_REQUIRED ON
    )

    add_executable(randomx_dataset_bench randomx_dataset_bench.cpp)
    target_include_directories(randomx_dataset_bench PRIVATE ${randomx_SOURCE_DIR}/src)
    target_link_libraries(randomx_dataset_bench PRIVATE randomx Threads::Threads)
    set_target_properties(randomx_dataset_bench PROPERTIES
        CXX_STANDARD 11
        CXX_STANDARD_REQUIRED ON
    )
endif()

install(TARGETS sleeppanda_randomx ARCHIVE DESTINATION lib)
install(TARGETS randomx ARCHIVE DESTINATION lib)
