// Milestone Herald: the finished mod from the "Your first C++ mod" tutorial.
//
// Build and run it without the game:
//   cmake -S examples/first-cpp-mod -B examples/first-cpp-mod/build
//   cmake --build examples/first-cpp-mod/build
//   fablex run examples/first-cpp-mod

#include "fablex_sdk.h"

#include <cstdio>
#include <string>
#include <string_view>

#if defined(_WIN32)
#define MOD_EXPORT extern "C" __declspec(dllexport)
#else
#define MOD_EXPORT extern "C" __attribute__((visibility("default")))
#endif

namespace {

constexpr std::string_view kModId = "first-cpp-mod";

// The host keeps this table valid until on_unload returns.
const FablexHostApi* g_host = nullptr;

// All plugin state lives here; FableExt hands it back to every callback as plugin_ctx.
struct Herald {
  unsigned frames = 0;
  float seconds = 0.0f;
  int announced = 0;
};
Herald g_state;

FablexStr str(std::string_view s) {
  return FablexStr{reinterpret_cast<const uint8_t*>(s.data()), s.size()};
}

void log(FablexLogLevel level, std::string_view message) {
  if (g_host != nullptr && g_host->log != nullptr) {
    g_host->log(g_host->host_ctx, str(kModId), level, str(message));
  }
}

// Sends a JSON payload to every subscriber of `topic`, Lua or native.
void emit(std::string_view topic, const std::string& json) {
  if (g_host != nullptr && g_host->emit_event != nullptr) {
    g_host->emit_event(g_host->host_ctx, str(kModId), str(topic), str(json));
  }
}

FablexStatus on_register(void* /*ctx*/, const FablexHostApi* host) {
  g_host = host;
  log(FablexLogLevel_Info, "Milestone Herald ready");
  return FablexStatus_Ok;
}

FablexStatus on_world_ready(void* /*ctx*/) {
  log(FablexLogLevel_Info, "The world is ready; counting play time");
  return FablexStatus_Ok;
}

FablexStatus on_tick(void* ctx, float dt_seconds) {
  auto* herald = static_cast<Herald*>(ctx);
  herald->frames += 1;
  herald->seconds += dt_seconds;
  if (static_cast<int>(herald->seconds) > herald->announced) {
    herald->announced = static_cast<int>(herald->seconds);
    char line[96];
    std::snprintf(line, sizeof line, "Second %d of play (%u frames)", herald->announced,
                  herald->frames);
    log(FablexLogLevel_Info, line);
    emit("first-cpp-mod.second", "{\"second\":" + std::to_string(herald->announced) + "}");
  }
  return FablexStatus_Ok;
}

FablexStatus on_unload(void* /*ctx*/) {
  log(FablexLogLevel_Info, "Goodbye");
  g_host = nullptr;
  return FablexStatus_Ok;
}

}  // namespace

MOD_EXPORT FablexStatus fablex_plugin_entry(const FablexHostApi* host, FablexPluginVTable* out) {
  if (host == nullptr || out == nullptr || host->struct_size < sizeof(FablexHostApi) ||
      host->abi_major != FABLEX_ABI_MAJOR) {
    return FablexStatus_ErrAbiMismatch;
  }
  *out = FablexPluginVTable{};
  out->struct_size = sizeof(FablexPluginVTable);
  out->abi_major = FABLEX_ABI_MAJOR;
  out->abi_minor = FABLEX_ABI_MINOR;
  out->plugin_ctx = &g_state;
  out->mod_id = str(kModId);
  out->on_register = on_register;
  out->on_world_ready = on_world_ready;
  out->on_tick = on_tick;
  out->on_unload = on_unload;
  return FablexStatus_Ok;
}
