# Cross-compile UxPlay's AirPlay protocol library (lib/) for Android.
#
# Mirrors the logic of UxPlay/lib/CMakeLists.txt, but:
#   * builds lib/mdnsd (the bundled minimal mDNSResponder) instead of
#     Avahi / Apple Bonjour dns_sd (upstream's default when USE_DNS_SD is off),
#   * compiles every sub-library (airplay, mdnsd, llhttp, playfair,
#     fairplay_v2) into one archive, libairplay.a (plus libairplay.so),
#   * links pre-built static libplist and libcrypto from deps/prefix.
#
# Upstream sources are used in place and are never modified.

cmake_minimum_required(VERSION 3.16)
project(uxplay_airplay C)

# ---------------------------------------------------------------------------
# Locations
# ---------------------------------------------------------------------------
# UxPlay/lib (upstream checkout, read-only). Override with -DUXPLAY_LIB_DIR=...
set(UXPLAY_LIB_DIR "${CMAKE_CURRENT_SOURCE_DIR}/../third_party/UxPlay/lib"
    CACHE PATH "Path to UxPlay/lib in an upstream UxPlay checkout")

# Where OpenSSL + libplist were installed (deps/prefix).
set(DEPS_PREFIX "${CMAKE_CURRENT_SOURCE_DIR}/../deps/prefix"
    CACHE PATH "Prefix containing static libcrypto.a and libplist-2.0.a")

if(NOT EXISTS "${UXPLAY_LIB_DIR}/raop.c")
  message(FATAL_ERROR "UXPLAY_LIB_DIR=${UXPLAY_LIB_DIR} does not look like UxPlay/lib")
endif()
if(NOT EXISTS "${DEPS_PREFIX}/lib/libcrypto.a")
  message(FATAL_ERROR "missing ${DEPS_PREFIX}/lib/libcrypto.a -- build deps first (see BUILD.md)")
endif()
if(NOT EXISTS "${DEPS_PREFIX}/lib/libplist-2.0.a")
  message(FATAL_ERROR "missing ${DEPS_PREFIX}/lib/libplist-2.0.a -- build deps first (see BUILD.md)")
endif()

# ---------------------------------------------------------------------------
# Sources: same set as upstream's lib/CMakeLists.txt + sub-directory libs
# ---------------------------------------------------------------------------
file(GLOB AIRPLAY_CORE_SRC CONFIGURE_DEPENDS "${UXPLAY_LIB_DIR}/*.c")
# n4air: patched copies (see patched/*.c.patch): EINTR-safe select loops; bounded audio hole wait
list(FILTER AIRPLAY_CORE_SRC EXCLUDE REGEX "/(httpd|raop_rtp|raop_rtp_mirror|raop_buffer)\\.c$")
list(APPEND AIRPLAY_CORE_SRC
    "${CMAKE_CURRENT_SOURCE_DIR}/patched/httpd.c"
    "${CMAKE_CURRENT_SOURCE_DIR}/patched/raop_rtp.c"
    "${CMAKE_CURRENT_SOURCE_DIR}/patched/raop_rtp_mirror.c"
    "${CMAKE_CURRENT_SOURCE_DIR}/patched/raop_buffer.c")
# n4air: patched copies (see patched/*.patch): LAN iface + host name overrides for Android
set(MDNSD_SRC "${CMAKE_CURRENT_SOURCE_DIR}/patched/mdnsd.c" "${CMAKE_CURRENT_SOURCE_DIR}/patched/dnssd_mdnsd.c")
file(GLOB LLHTTP_SRC         CONFIGURE_DEPENDS "${UXPLAY_LIB_DIR}/llhttp/*.c")
file(GLOB PLAYFAIR_SRC       CONFIGURE_DEPENDS "${UXPLAY_LIB_DIR}/playfair/*.c")
file(GLOB FAIRPLAY_V2_SRC    CONFIGURE_DEPENDS "${UXPLAY_LIB_DIR}/fairplay_v2/*.c")

list(LENGTH AIRPLAY_CORE_SRC _n)
message(STATUS "UxPlay sources: ${_n} core, ${MDNSD_SRC} mdnsd, ...")

set(AIRPLAY_SRC
    ${AIRPLAY_CORE_SRC}
    ${MDNSD_SRC}
    ${LLHTTP_SRC}
    ${PLAYFAIR_SRC}
    ${FAIRPLAY_V2_SRC})

# ---------------------------------------------------------------------------
# libplist version -> PLIST_210 / PLIST_230 (upstream does this via pkg-config)
# ---------------------------------------------------------------------------
set(PLIST_VERSION "0.0.0")
set(_pc "${DEPS_PREFIX}/lib/pkgconfig/libplist-2.0.pc")
if(EXISTS "${_pc}")
  file(STRINGS "${_pc}" _ver_line REGEX "^Version:")
  if(_ver_line)
    string(REGEX REPLACE "^Version:[ \t]*" "" PLIST_VERSION "${_ver_line}")
  endif()
endif()
message(STATUS "libplist version: ${PLIST_VERSION}")

set(PLIST_DEFS)
if(PLIST_VERSION VERSION_GREATER_EQUAL 2.1.0)
  list(APPEND PLIST_DEFS PLIST_210)
endif()
if(PLIST_VERSION VERSION_GREATER_EQUAL 2.3.0)
  list(APPEND PLIST_DEFS PLIST_230)
endif()

# ---------------------------------------------------------------------------
# Feature checks (upstream: CHECK_INCLUDE_FILES("sys/endian.h" BSD))
# ---------------------------------------------------------------------------
include(CheckIncludeFile)
check_include_file("sys/endian.h" HAVE_SYS_ENDIAN_H)
if(HAVE_SYS_ENDIAN_H)
  list(APPEND PLIST_DEFS SYS_ENDIAN_H)
endif()

# ---------------------------------------------------------------------------
# Compile definitions / flags (mirrors upstream "Common Linux cflags")
# ---------------------------------------------------------------------------
set(AIRPLAY_DEFS
    STANDALONE
    __STDC_CONSTANT_MACROS
    __STDC_LIMIT_MACROS
    TARGET_POSIX
    _LINUX
    PIC
    _REENTRANT
    _LARGEFILE64_SOURCE
    _FILE_OFFSET_BITS=64
    NOHOLD
    OPENSSL_API_COMPAT=0x10101000L
    ${PLIST_DEFS})

set(AIRPLAY_INCLUDES
    "${UXPLAY_LIB_DIR}"
    "${UXPLAY_LIB_DIR}/playfair"
    "${UXPLAY_LIB_DIR}/fairplay_v2"
    "${UXPLAY_LIB_DIR}/llhttp"
    "${UXPLAY_LIB_DIR}/mdnsd"
    "${DEPS_PREFIX}/include")

set(AIRPLAY_WARNINGS -Wall)

# ---------------------------------------------------------------------------
# Objects (PIC so they can feed both the archive and the .so)
# ---------------------------------------------------------------------------
add_library(airplay_obj OBJECT ${AIRPLAY_SRC})
target_compile_definitions(airplay_obj PRIVATE ${AIRPLAY_DEFS})
target_include_directories(airplay_obj PRIVATE ${AIRPLAY_INCLUDES})
target_compile_options(airplay_obj PRIVATE ${AIRPLAY_WARNINGS} -fPIC)

# ---------------------------------------------------------------------------
# Static archive
# ---------------------------------------------------------------------------
add_library(airplay STATIC $<TARGET_OBJECTS:airplay_obj>)
set_target_properties(airplay PROPERTIES OUTPUT_NAME airplay)
target_include_directories(airplay INTERFACE ${AIRPLAY_INCLUDES})
target_compile_definitions(airplay INTERFACE ${AIRPLAY_DEFS})
target_link_libraries(airplay INTERFACE
    "${DEPS_PREFIX}/lib/libplist-2.0.a"
    "${DEPS_PREFIX}/lib/libcrypto.a"
    m)

# ---------------------------------------------------------------------------
# Shared library (same objects; deps pulled in statically)
# ---------------------------------------------------------------------------
add_library(airplay_shared SHARED $<TARGET_OBJECTS:airplay_obj>)
set_target_properties(airplay_shared PROPERTIES
    OUTPUT_NAME airplay
    LINKER_LANGUAGE C)
target_include_directories(airplay_shared INTERFACE ${AIRPLAY_INCLUDES})
target_link_libraries(airplay_shared PRIVATE
    "${DEPS_PREFIX}/lib/libplist-2.0.a"
    "${DEPS_PREFIX}/lib/libcrypto.a"
    m
    ${CMAKE_DL_LIBS})

install(TARGETS airplay airplay_shared
        ARCHIVE DESTINATION lib
        LIBRARY DESTINATION lib)
install(DIRECTORY "${UXPLAY_LIB_DIR}/" DESTINATION include/airplay
        FILES_MATCHING PATTERN "*.h"
        PATTERN "dns_sd" EXCLUDE)
