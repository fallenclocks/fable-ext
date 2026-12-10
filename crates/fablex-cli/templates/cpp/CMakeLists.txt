cmake_minimum_required(VERSION 3.16)
project(__CRATE__ LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)

# One shared library named exactly like manifest.json's plugin entry: __CRATE__.dll on
# Windows (and __CRATE__.so elsewhere, for `fablex run`).
add_library(__CRATE__ SHARED src/plugin.cpp)
target_include_directories(__CRATE__ PRIVATE include)
set_target_properties(__CRATE__ PROPERTIES PREFIX "" CXX_VISIBILITY_PRESET hidden)
if(MSVC)
  target_compile_options(__CRATE__ PRIVATE /W4)
  # Link the C++ runtime statically so players don't need a VC++ redistributable.
  set_property(TARGET __CRATE__ PROPERTY MSVC_RUNTIME_LIBRARY "MultiThreaded$<$<CONFIG:Debug>:Debug>")
else()
  target_compile_options(__CRATE__ PRIVATE -Wall -Wextra)
endif()
