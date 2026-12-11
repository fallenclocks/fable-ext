// __NAME__ (__MOD_ID__): a FableExt native plugin in C++.
//
// Build:  cmake -S . -B build && cmake --build build
// Run:    fablex run .        (finds build/ automatically)
//
// include/fablex.hpp is a small wrapper over the C API in include/fablex_sdk.h: it checks
// the ABI version, writes fablex_plugin_entry and gives you fablex::Host for logging,
// events, settings and co-save data.

#include "fablex.hpp"

class Mod : public fablex::Plugin {
 public:
  void on_register(fablex::Host& host) override { host.info("Hello from __MOD_ID__!"); }

  void on_world_ready() override { host().info("The world is ready."); }
};

FABLEX_PLUGIN(Mod, "__MOD_ID__")
