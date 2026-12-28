cmake_minimum_required(VERSION 3.20)

project(af_zone_verify LANGUAGES C CXX)

if(POLICY CMP0091)
    cmake_policy(SET CMP0091 NEW)
endif()

set(OAT_SRC_ROOT "" CACHE PATH "Path to OpenAssetTools source checkout containing build/lib/Release_x64")

if(NOT OAT_SRC_ROOT)
    if(DEFINED ENV{AF_OAT_SRC_ROOT} AND NOT "$ENV{AF_OAT_SRC_ROOT}" STREQUAL "")
        set(OAT_SRC_ROOT "$ENV{AF_OAT_SRC_ROOT}")
    else()
        get_filename_component(_af_sibling_oat "${CMAKE_CURRENT_SOURCE_DIR}/../../../OpenAssetTools" ABSOLUTE)
        if(EXISTS "${_af_sibling_oat}/build/lib/Release_x64/ZoneLoading.lib")
            set(OAT_SRC_ROOT "${_af_sibling_oat}")
        endif()
    endif()
endif()

if(NOT OAT_SRC_ROOT)
    message(FATAL_ERROR
        "OAT_SRC_ROOT is not set. Pass -DOAT_SRC_ROOT=<path-to-OpenAssetTools> "
        "or set the AF_OAT_SRC_ROOT environment variable.")
endif()

get_filename_component(OAT_SRC_ROOT "${OAT_SRC_ROOT}" ABSOLUTE)
set(OAT_LIB_DIR "${OAT_SRC_ROOT}/build/lib/Release_x64")

if(NOT EXISTS "${OAT_LIB_DIR}/ZoneLoading.lib")
    message(FATAL_ERROR
        "Required OpenAssetTools static library not found: ${OAT_LIB_DIR}/ZoneLoading.lib. "
        "Verify OAT_SRC_ROOT points to an OpenAssetTools checkout built in Release_x64.")
endif()

if(MSVC)
    set(CMAKE_MSVC_RUNTIME_LIBRARY "MultiThreadedDLL")
endif()

add_executable(af_zone_verify
    src/main.cpp
    src/seh_guard.c
)

set_target_properties(af_zone_verify PROPERTIES
    CXX_STANDARD 23
    CXX_STANDARD_REQUIRED ON
    CXX_EXTENSIONS OFF
)

target_include_directories(af_zone_verify PRIVATE
    "${OAT_SRC_ROOT}/src/ZoneLoading"
    "${OAT_SRC_ROOT}/src/ZoneCommon"
    "${OAT_SRC_ROOT}/src/Common"
    "${OAT_SRC_ROOT}/src/ObjCommon"
    "${OAT_SRC_ROOT}/src/Parser"
    "${OAT_SRC_ROOT}/src/Cryptography"
    "${OAT_SRC_ROOT}/src/XMemCompress"
    "${OAT_SRC_ROOT}/src/Utils"
    "${OAT_SRC_ROOT}/src/ZoneCode"
    "${OAT_SRC_ROOT}/build/src/ZoneCode"
    "${OAT_SRC_ROOT}/thirdparty/zlib"
    "${OAT_SRC_ROOT}/thirdparty/zlib/contrib/minizip"
)

if(MSVC)
    target_compile_options(af_zone_verify PRIVATE
        $<$<COMPILE_LANGUAGE:CXX>:/std:c++latest>
        $<$<COMPILE_LANGUAGE:CXX>:/EHsc>
        /O2
        /MD
    )
    target_compile_definitions(af_zone_verify PRIVATE
        WIN32
        ARCH_x64
        NOMINMAX
        NDEBUG
        _CRT_SECURE_NO_WARNINGS
        ZLIB_CONST
    )
endif()

set(OAT_STATIC_LIBS
    ZoneLoading
    ZoneCommon
    ObjCommon
    Common
    Parser
    Cryptography
    Utils
    XMemCompress
    zlib
    lzx
    minizip
    salsa20
    libtomcrypt
    libtommath
)

foreach(_lib IN LISTS OAT_STATIC_LIBS)
    set(_lib_path "${OAT_LIB_DIR}/${_lib}.lib")
    if(NOT EXISTS "${_lib_path}")
        message(FATAL_ERROR "Missing required OpenAssetTools library: ${_lib_path}")
    endif()
    target_link_libraries(af_zone_verify PRIVATE "${_lib_path}")
endforeach()

if(WIN32)
    target_link_libraries(af_zone_verify PRIVATE advapi32.lib)
endif()
