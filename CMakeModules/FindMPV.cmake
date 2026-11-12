###############################################################################
# CMake module to search for the mpv libraries.
#
# WARNING: This module is experimental work in progress.
#
# Based one FindVLC.cmake by:
# Copyright (c) 2011 Michael Jansen <info@michael-jansen.biz>
# Modified by Tobias Hieta <tobias@hieta.se>
#
# Redistribution and use is allowed according to the terms of the BSD license.
# For details see the accompanying COPYING-CMAKE-SCRIPTS file.
#
###############################################################################

#
### Global Configuration Section
#
SET(_MPV_REQUIRED_VARS MPV_INCLUDE_DIR MPV_LIBRARY)

#
### MPV uses pkgconfig.
#
if(PKG_CONFIG_FOUND)
  pkg_check_modules(PC_MPV QUIET mpv)
endif(PKG_CONFIG_FOUND)

#
### Look for the include files.
#
find_path(
  MPV_INCLUDE_DIR
  NAMES mpv/client.h
  HINTS
      ${PC_MPV_INCLUDEDIR}
      ${PC_MPV_INCLUDE_DIRS} # Unused for MPV but anyway
  DOC "MPV include directory"
)

#
### Look for the libraries
#
set(_MPV_LIBRARY_NAMES mpv)
if(PC_MPV_LIBRARIES)
  set(_MPV_LIBRARY_NAMES ${PC_MPV_LIBRARIES})
endif(PC_MPV_LIBRARIES)

foreach(l ${_MPV_LIBRARY_NAMES})
  find_library(
    MPV_LIBRARY_${l}
    NAMES ${l}
    HINTS
      ${PC_MPV_LIBDIR}
      ${PC_MPV_LIBRARY_DIRS} # Unused for MPV but anyway
    PATH_SUFFIXES lib${LIB_SUFFIX}
  )
  list(APPEND MPV_LIBRARY ${MPV_LIBRARY_${l}})
endforeach()

get_filename_component(_MPV_LIBRARY_DIR ${MPV_LIBRARY_mpv} PATH)
mark_as_advanced(MPV_LIBRARY)

set(MPV_LIBRARY_DIRS _MPV_LIBRARY_DIR)
list(REMOVE_DUPLICATES MPV_LIBRARY_DIRS)

mark_as_advanced(MPV_INCLUDE_DIR)
mark_as_advanced(MPV_LIBRARY_DIRS)
set(MPV_INCLUDE_DIRS ${MPV_INCLUDE_DIR})

#
### Check the render API used by GLPlayer.
#
if(MPV_INCLUDE_DIR AND MPV_LIBRARY)
  include(CheckCXXSourceCompiles)
  include(CMakePushCheckState)
  cmake_push_check_state(RESET)
  set(CMAKE_REQUIRED_INCLUDES "${MPV_INCLUDE_DIR}")
  set(CMAKE_REQUIRED_LIBRARIES "${MPV_LIBRARY}")
  unset(MPV_HAS_BLOCK_FOR_TARGET_TIME CACHE)
  check_cxx_source_compiles([=[
    #include <mpv/render.h>
    #include <mpv/client.h>
    int main() {
      (void) MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME;
      return mpv_client_api_version() == 0;
    }
  ]=] MPV_HAS_BLOCK_FOR_TARGET_TIME)
  cmake_pop_check_state()
endif()

include(FindPackageHandleStandardArgs)
find_package_handle_standard_args(
  MPV
  REQUIRED_VARS ${_MPV_REQUIRED_VARS} MPV_HAS_BLOCK_FOR_TARGET_TIME
  REASON_FAILURE_MESSAGE "libmpv must provide MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME in mpv/render.h and a linkable client library"
)

if(MPV_FOUND)
  message(STATUS
          "Found MPV: ${MPV_LIBRARY}, ${MPV_INCLUDE_DIR}")
endif()
