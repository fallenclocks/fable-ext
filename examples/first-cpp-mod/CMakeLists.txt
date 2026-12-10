cmake_minimum_required(VERSION 3.16)
project(first_cpp_mod LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)

add_library(first_cpp_mod SHARED src/plugin.cpp)
# A mod made with `fablex new --lang cpp` has its own copy in include/; this example uses
# the header in this checkout so CI tests them together.
target_include_directories(first_cpp_mod PRIVATE ${CMAKE_CURRENT_SOURCE_DIR}/../../sdk-types)
set_target_properties(first_cpp_mod PROPERTIES PREFIX "" CXX_VISIBILITY_PRESET hidden)
if(MSVC)
  target_compile_options(first_cpp_mod PRIVATE /W4 /WX)
  set_property(TARGET first_cpp_mod PROPERTY MSVC_RUNTIME_LIBRARY "MultiThreaded$<$<CONFIG:Debug>:Debug>")
else()
  target_compile_options(first_cpp_mod PRIVATE -Wall -Wextra -Werror)
endif()
