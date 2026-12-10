// __NAME__ (__MOD_ID__): a FableExt native plugin in C++.
//
// Build:  cmake -S . -B build && cmake --build build
// Run:    fablex run .        (finds build/ automatically)

#include "fablex_sdk.h"

#include <string_view>

#if defined(_WIN32)
#define MOD_EXPORT extern "C" __declspec(dllexport)
#else
#define MOD_EXPORT extern "C" __attribute__((visibility("default")))
#endif

namespace {

constexpr std::string_view kModId = "__MOD_ID__";

// The host keeps this table valid until on_unload returns.
const FablexHostApi* g_host = nullptr;

FablexStr str(std::string_view s) {
  return FablexStr{reinterpret_cast<const uint8_t*>(s.data()), s.size()};
}

void log(FablexLogLevel level, std::string_view message) {
  if (g_host != nullptr && g_host->log != nullptr) {
    g_host->log(g_host->host_ctx, str(kModId), level, str(message));
  }
}

FablexStatus on_register(void* /*plugin_ctx*/, const FablexHostApi* host) {
  g_host = host;
  log(FablexLogLevel_Info, "Hello from __MOD_ID__!");
  return FablexStatus_Ok;
}

FablexStatus on_world_ready(void* /*plugin_ctx*/) {
  log(FablexLogLevel_Info, "The world is ready.");
  return FablexStatus_Ok;
}

FablexStatus on_unload(void* /*plugin_ctx*/) {
  g_host = nullptr;
  return FablexStatus_Ok;
}

}  // namespace

// The one function FableExt looks for: fill in the callbacks and say which ABI you built for.
MOD_EXPORT FablexStatus fablex_plugin_entry(const FablexHostApi* host, FablexPluginVTable* out) {
  if (host == nullptr || out == nullptr || host->struct_size < sizeof(FablexHostApi) ||
      host->abi_major != FABLEX_ABI_MAJOR) {
    return FablexStatus_ErrAbiMismatch;
  }
  *out = FablexPluginVTable{};
  out->struct_size = sizeof(FablexPluginVTable);
  out->abi_major = FABLEX_ABI_MAJOR;
  out->abi_minor = FABLEX_ABI_MINOR;
  out->mod_id = str(kModId);
  out->on_register = on_register;
  out->on_world_ready = on_world_ready;
  out->on_unload = on_unload;
  return FablexStatus_Ok;
}
