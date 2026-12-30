# -----------------------------------------------------------------------------
# ESSENTIAL PROCESS:
# CMake packaging definition for the microservice-toolbox C++17 header-only SDK.
# Enables external L3/L4/L5 services to consume microservice_toolbox::toolbox via
# CMake FetchContent or add_subdirectory without hardcoded relative paths.
#
# DATA FLOW:
# ../VERSION.txt (Fail-Fast) -> project(VERSION) -> INTERFACE target microservice_toolbox::toolbox
# Optional libdistconf discovery -> INTERFACE link libraries
#
# KEY PARAMETERS:
# - LIBDISTCONF_PATH: Optional environment override pointing to libdistconf shared library.
# -----------------------------------------------------------------------------

cmake_minimum_required(VERSION 3.16)

# -----------------------------------------------------------------------------
# Fail-Fast Version Resolution (VERSION.txt is sole source of truth)
# -----------------------------------------------------------------------------
set(_MICROSERVICE_TOOLBOX_VERSION_FILE "${CMAKE_CURRENT_SOURCE_DIR}/../VERSION.txt")
if(NOT EXISTS "${_MICROSERVICE_TOOLBOX_VERSION_FILE}")
    message(FATAL_ERROR "microservice-toolbox: VERSION.txt not found at ${_MICROSERVICE_TOOLBOX_VERSION_FILE} (FAIL-FAST)")
endif()

file(READ "${_MICROSERVICE_TOOLBOX_VERSION_FILE}" _MICROSERVICE_TOOLBOX_RAW_VERSION)
string(STRIP "${_MICROSERVICE_TOOLBOX_RAW_VERSION}" MICROSERVICE_TOOLBOX_VERSION)
if(NOT MICROSERVICE_TOOLBOX_VERSION)
    message(FATAL_ERROR "microservice-toolbox: VERSION.txt is empty at ${_MICROSERVICE_TOOLBOX_VERSION_FILE} (FAIL-FAST)")
endif()

project(microservice_toolbox VERSION ${MICROSERVICE_TOOLBOX_VERSION} LANGUAGES C CXX)

# -----------------------------------------------------------------------------
# Header-Only INTERFACE Target Definition
# -----------------------------------------------------------------------------
find_package(Threads REQUIRED)

add_library(microservice_toolbox INTERFACE)
add_library(microservice_toolbox::toolbox ALIAS microservice_toolbox)

target_compile_features(microservice_toolbox INTERFACE cxx_std_17)
target_include_directories(microservice_toolbox INTERFACE
    $<BUILD_INTERFACE:${CMAKE_CURRENT_SOURCE_DIR}/include>
    $<INSTALL_INTERFACE:include>
)
target_link_libraries(microservice_toolbox INTERFACE Threads::Threads)
if(WIN32)
    target_link_libraries(microservice_toolbox INTERFACE ws2_32)
else()
    target_link_libraries(microservice_toolbox INTERFACE ${CMAKE_DL_LIBS})
endif()

# -----------------------------------------------------------------------------
# Optional Runtime libdistconf Discovery (Loaded via dlopen/LoadLibraryA)
# -----------------------------------------------------------------------------
set(_DEFAULT_REQUIRE_DISTCONF OFF)
if("$ENV{CI}" STREQUAL "true" OR "$ENV{STRICT_INTEGRATION}" STREQUAL "true")
    set(_DEFAULT_REQUIRE_DISTCONF ON)
endif()
option(MICROSERVICE_TOOLBOX_REQUIRE_DISTCONF "Fail CMake configuration when libdistconf shared library is missing" ${_DEFAULT_REQUIRE_DISTCONF})
set(MICROSERVICE_TOOLBOX_DISTCONF_LIB "" CACHE FILEPATH "Optional path to libdistconf shared library")

if(NOT MICROSERVICE_TOOLBOX_DISTCONF_LIB AND DEFINED ENV{LIBDISTCONF_PATH} AND NOT "$ENV{LIBDISTCONF_PATH}" STREQUAL "")
    if(IS_DIRECTORY "$ENV{LIBDISTCONF_PATH}")
        find_library(_ENV_DISTCONF_LIB
            NAMES distconf libdistconf
            PATHS "$ENV{LIBDISTCONF_PATH}"
            NO_DEFAULT_PATH
        )
        if(_ENV_DISTCONF_LIB)
            set(MICROSERVICE_TOOLBOX_DISTCONF_LIB "${_ENV_DISTCONF_LIB}")
        endif()
    elseif(EXISTS "$ENV{LIBDISTCONF_PATH}")
        set(MICROSERVICE_TOOLBOX_DISTCONF_LIB "$ENV{LIBDISTCONF_PATH}")
    endif()
endif()

if(NOT MICROSERVICE_TOOLBOX_DISTCONF_LIB)
    set(_DISTCONF_SEARCH_PATHS
        "/usr/local/lib"
        "${CMAKE_CURRENT_SOURCE_DIR}/../../distributed-config/distconf/libdistconf"
    )
    if(DEFINED ENV{USERPROFILE} AND NOT "$ENV{USERPROFILE}" STREQUAL "")
        list(PREPEND _DISTCONF_SEARCH_PATHS "$ENV{USERPROFILE}/.bastien/lib")
    endif()
    if(DEFINED ENV{HOME} AND NOT "$ENV{HOME}" STREQUAL "")
        list(PREPEND _DISTCONF_SEARCH_PATHS "$ENV{HOME}/.bastien/lib")
    endif()

    find_library(_FOUND_DISTCONF_LIB
        NAMES distconf libdistconf
        PATHS ${_DISTCONF_SEARCH_PATHS}
    )
    if(_FOUND_DISTCONF_LIB)
        set(MICROSERVICE_TOOLBOX_DISTCONF_LIB "${_FOUND_DISTCONF_LIB}")
    elseif(WIN32)
        foreach(_cand_dir IN LISTS _DISTCONF_SEARCH_PATHS)
            if(EXISTS "${_cand_dir}/libdistconf.dll")
                set(MICROSERVICE_TOOLBOX_DISTCONF_LIB "${_cand_dir}/libdistconf.dll")
                break()
            endif()
        endforeach()
    endif()
endif()

if(MICROSERVICE_TOOLBOX_DISTCONF_LIB)
    message(STATUS "microservice_toolbox: found runtime libdistconf at ${MICROSERVICE_TOOLBOX_DISTCONF_LIB}")
    get_filename_component(_DISTCONF_LIB_DIR "${MICROSERVICE_TOOLBOX_DISTCONF_LIB}" DIRECTORY)
elseif(MICROSERVICE_TOOLBOX_REQUIRE_DISTCONF)
    message(FATAL_ERROR "microservice_toolbox: libdistconf is required in strict/CI mode (run 'make build-lib' or set LIBDISTCONF_PATH)")
else()
    message(STATUS "microservice_toolbox: runtime libdistconf not found; exporting header-only interface")
endif()

# Optional libcurl discovery for native HTTPS WireTap hub reporting
find_package(CURL QUIET)
if(CURL_FOUND)
    message(STATUS "microservice_toolbox: found optional libcurl; enabling HTTPS WireTap reporter")
    target_compile_definitions(microservice_toolbox INTERFACE MICROSERVICE_TOOLBOX_WITH_CURL=1)
    target_link_libraries(microservice_toolbox INTERFACE CURL::libcurl)
endif()

# -----------------------------------------------------------------------------
# Standalone Header-Only Unit Tests (C11 & C++17)
# -----------------------------------------------------------------------------
if(CMAKE_PROJECT_NAME STREQUAL PROJECT_NAME)
    include(CTest)
    if(BUILD_TESTING)
        add_executable(test_version tests/test_version.cpp)
        target_link_libraries(test_version PRIVATE microservice_toolbox::toolbox)
        add_test(NAME test_version COMMAND test_version WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}")

        add_executable(test_contracts_c tests/test_contracts_c.c)
        set_target_properties(test_contracts_c PROPERTIES C_STANDARD 11 C_STANDARD_REQUIRED ON)
        target_link_libraries(test_contracts_c PRIVATE microservice_toolbox::toolbox)
        add_test(NAME test_contracts_c COMMAND test_contracts_c WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}")

        if(MICROSERVICE_TOOLBOX_DISTCONF_LIB)
            add_executable(test_config tests/test_config.cpp)
            target_link_libraries(test_config PRIVATE microservice_toolbox::toolbox)
            add_test(NAME test_config COMMAND test_config WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}")
            set_tests_properties(test_config PROPERTIES ENVIRONMENT "TEST_HOST=127.0.0.5;LIBDISTCONF_PATH=${MICROSERVICE_TOOLBOX_DISTCONF_LIB}")

            add_executable(test_spec tests/test_spec.cpp)
            target_link_libraries(test_spec PRIVATE microservice_toolbox::toolbox)
            add_test(NAME test_spec COMMAND test_spec WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}")
            set_tests_properties(test_spec PROPERTIES ENVIRONMENT "LIBDISTCONF_PATH=${MICROSERVICE_TOOLBOX_DISTCONF_LIB}")

            add_executable(test_modules tests/test_modules.cpp)
            target_link_libraries(test_modules PRIVATE microservice_toolbox::toolbox)
            add_test(NAME test_modules COMMAND test_modules WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}")
            set_tests_properties(test_modules PROPERTIES ENVIRONMENT "LIBDISTCONF_PATH=${MICROSERVICE_TOOLBOX_DISTCONF_LIB}")

            add_executable(test_notification tests/test_notification.cpp)
            target_link_libraries(test_notification PRIVATE microservice_toolbox::toolbox)
            add_test(NAME test_notification COMMAND test_notification WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}")
            set_tests_properties(test_notification PROPERTIES ENVIRONMENT "LIBDISTCONF_PATH=${MICROSERVICE_TOOLBOX_DISTCONF_LIB}")

            add_executable(test_specs_conformance tests/test_specs_conformance.cpp)
            target_link_libraries(test_specs_conformance PRIVATE microservice_toolbox::toolbox)
            add_test(NAME test_specs_conformance COMMAND test_specs_conformance WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}")
            set_tests_properties(test_specs_conformance PROPERTIES ENVIRONMENT "LIBDISTCONF_PATH=${MICROSERVICE_TOOLBOX_DISTCONF_LIB}")
        endif()
    endif()
endif()
