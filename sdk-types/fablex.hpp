// fablex.hpp: a small header-only C++17 wrapper over fablex_sdk.h for FableExt native
// plugins.
//
// SPDX-License-Identifier: MIT
//
// What it does for you:
//   - FABLEX_PLUGIN(MyPlugin, "my-mod") writes fablex_plugin_entry, checks the host's ABI
//     version and table size, and routes the callbacks to your class.
//   - fablex::Host wraps the host table: logging, events (with lambdas), co-save, config,
//     capabilities and address IDs. Every call checks that the running FableExt has that
//     function (an older FableExt has a shorter table), so a missing one fails cleanly
//     instead of crashing.
//   - std::string_view in, std::string / std::optional out. No exceptions cross into
//     FableExt: callbacks that throw return FablexStatus_ErrInternal.
//
// Minimal plugin:
//
//   #include "fablex.hpp"
//
//   class Hello : public fablex::Plugin {
//    public:
//     void on_register(fablex::Host& host) override { host.info("Hello!"); }
//   };
//   FABLEX_PLUGIN(Hello, "hello-mod")
//
// The plain C API in fablex_sdk.h stays available: host.raw() returns the table.

#ifndef FABLEX_HPP
#define FABLEX_HPP

#include "fablex_sdk.h"

#include <cstddef>
#include <cstdint>
#include <cstdlib>
#include <functional>
#include <memory>
#include <optional>
#include <string>
#include <string_view>
#include <vector>

#if defined(_WIN32)
#define FABLEX_EXPORT extern "C" __declspec(dllexport)
#else
#define FABLEX_EXPORT extern "C" __attribute__((visibility("default")))
#endif

namespace fablex {

/// A borrowed UTF-8 string for the C API. `s` must outlive the call.
inline FablexStr str(std::string_view s) noexcept {
  return FablexStr{reinterpret_cast<const uint8_t*>(s.data()), s.size()};
}

/// A view of a string the host passed in (valid only during the callback).
inline std::string_view view(FablexStr s) noexcept {
  return s.ptr == nullptr ? std::string_view{}
                          : std::string_view{reinterpret_cast<const char*>(s.ptr), s.len};
}

/// True when the running FableExt's host table has `field` and it is set. Hosts from older
/// FableExt releases have shorter tables; reading past `struct_size` would be a bug.
#define FABLEX_HOST_HAS(api, field)                                                      \
  ((api) != nullptr &&                                                                   \
   (api)->struct_size >= offsetof(FablexHostApi, field) + sizeof((api)->field) &&        \
   (api)->field != nullptr)

class Host {
 public:
  Host() = default;
  Host(const FablexHostApi* api, std::string_view mod_id) : api_(api), mod_id_(mod_id) {}

  /// The C host table, for functions this wrapper does not cover.
  const FablexHostApi* raw() const noexcept { return api_; }
  std::string_view mod_id() const noexcept { return mod_id_; }
  bool valid() const noexcept { return api_ != nullptr; }

  // ---- logging ------------------------------------------------------------------------

  FablexStatus log(FablexLogLevel level, std::string_view message) const {
    if (!FABLEX_HOST_HAS(api_, log)) return FablexStatus_ErrNotFound;
    return api_->log(api_->host_ctx, str(mod_id_), level, str(message));
  }
  void debug(std::string_view m) const { log(FablexLogLevel_Debug, m); }
  void info(std::string_view m) const { log(FablexLogLevel_Info, m); }
  void warn(std::string_view m) const { log(FablexLogLevel_Warn, m); }
  void error(std::string_view m) const { log(FablexLogLevel_Error, m); }

  // ---- events -------------------------------------------------------------------------

  /// Sends a JSON payload to every subscriber of `topic`, Lua or native.
  FablexStatus emit(std::string_view topic, std::string_view json = "null") const {
    if (!FABLEX_HOST_HAS(api_, emit_event)) return FablexStatus_ErrNotFound;
    return api_->emit_event(api_->host_ctx, str(mod_id_), str(topic), str(json));
  }

  using EventHandler = std::function<void(std::string_view topic, std::string_view json)>;

  /// Calls `handler` for each event on `topic` (`"*"` for all). The handler lives as long
  /// as this Host; keep the Host (FABLEX_PLUGIN does) for the plugin's lifetime.
  FablexStatus subscribe(std::string_view topic, EventHandler handler) {
    if (!FABLEX_HOST_HAS(api_, subscribe_event)) return FablexStatus_ErrNotFound;
    handlers_.push_back(std::make_unique<EventHandler>(std::move(handler)));
    FablexCallbackHandle handle{};
    const FablexStatus st =
        api_->subscribe_event(api_->host_ctx, str(mod_id_), str(topic), &Host::on_event,
                              handlers_.back().get(), &handle);
    if (st != FablexStatus_Ok) handlers_.pop_back();
    return st;
  }

  // ---- config -------------------------------------------------------------------------

  /// The mod's settings as TOML text: config.defaults.toml merged with the player's
  /// FableExtMods/_config/<mod_id>.toml. Empty optional when there is none.
  std::optional<std::string> config_toml() const {
    if (!FABLEX_HOST_HAS(api_, get_config_toml)) return std::nullopt;
    return read_buffer([&](uint8_t* buf, size_t cap, size_t* len) {
      return api_->get_config_toml(api_->host_ctx, str(mod_id_), buf, cap, len);
    });
  }

  /// A top-level `key = value` from config_toml(), as written (strings without quotes).
  /// Enough for flat settings; parse config_toml() yourself for tables and arrays.
  std::optional<std::string> config_value(std::string_view key) const {
    const auto text = config_toml();
    if (!text) return std::nullopt;
    return detail_find_top_level(*text, key);
  }

  long long config_int(std::string_view key, long long fallback) const {
    const auto v = config_value(key);
    if (!v || v->empty()) return fallback;
    char* end = nullptr;
    const long long n = std::strtoll(v->c_str(), &end, 10);
    return (end != nullptr && *end == '\0') ? n : fallback;
  }

  double config_float(std::string_view key, double fallback) const {
    const auto v = config_value(key);
    if (!v || v->empty()) return fallback;
    char* end = nullptr;
    const double n = std::strtod(v->c_str(), &end);
    return (end != nullptr && *end == '\0') ? n : fallback;
  }

  bool config_bool(std::string_view key, bool fallback) const {
    const auto v = config_value(key);
    if (v == std::optional<std::string>{"true"}) return true;
    if (v == std::optional<std::string>{"false"}) return false;
    return fallback;
  }

  // ---- co-save ------------------------------------------------------------------------

  /// Bytes this mod stored under `key` in the current save, if any.
  std::optional<std::string> cosave_get(std::string_view key) const {
    if (!FABLEX_HOST_HAS(api_, cosave_get)) return std::nullopt;
    return read_buffer([&](uint8_t* buf, size_t cap, size_t* len) {
      return api_->cosave_get(api_->host_ctx, str(mod_id_), str(key), buf, cap, len);
    });
  }

  FablexStatus cosave_set(std::string_view key, std::string_view bytes) const {
    if (!FABLEX_HOST_HAS(api_, cosave_set)) return FablexStatus_ErrNotFound;
    const FablexBytes value{reinterpret_cast<const uint8_t*>(bytes.data()), bytes.size()};
    return api_->cosave_set(api_->host_ctx, str(mod_id_), str(key), value);
  }

  FablexStatus cosave_delete(std::string_view key) const {
    if (!FABLEX_HOST_HAS(api_, cosave_delete)) return FablexStatus_ErrNotFound;
    return api_->cosave_delete(api_->host_ctx, str(mod_id_), str(key));
  }

  // ---- capabilities and game code -----------------------------------------------------

  /// True when the running FableExt and game build offer `name` (e.g. "actors.events").
  bool has_capability(std::string_view name) const {
    return FABLEX_HOST_HAS(api_, has_capability) &&
           api_->has_capability(api_->host_ctx, str(name));
  }

  /// Address of an address-library ID on the running build. List the ID in manifest
  /// `requires_ids` so FableExt disables the mod cleanly when it does not resolve.
  std::optional<uint64_t> resolve_id(std::string_view id) const {
    if (!FABLEX_HOST_HAS(api_, resolve_id)) return std::nullopt;
    uint64_t address = 0;
    if (api_->resolve_id(api_->host_ctx, str(mod_id_), str(id), &address) != FablexStatus_Ok) {
      return std::nullopt;
    }
    return address;
  }

  /// Offset of a `field_offset` ID (e.g. "character.health") on the running build.
  std::optional<uint32_t> resolve_field(std::string_view id) const {
    if (!FABLEX_HOST_HAS(api_, resolve_field)) return std::nullopt;
    uint32_t offset = 0;
    uint32_t type = 0;
    if (api_->resolve_field(api_->host_ctx, str(mod_id_), str(id), &offset, &type) !=
        FablexStatus_Ok) {
      return std::nullopt;
    }
    return offset;
  }

  // ---- value pipelines (ABI 0.3) ------------------------------------------------------

  /// Registers a dynamic pipeline callback for `phase` (`FABLEX_PIPELINE_PHASE_*`) on `seam`.
  std::optional<uint64_t> pipeline_register(std::string_view seam, uint32_t phase,
                                            FablexPipelineCallbackFn cb, void* user_data = nullptr,
                                            int32_t priority = 0, uint32_t flags = 0) const {
    if (!FABLEX_HOST_HAS(api_, pipeline_register)) return std::nullopt;
    uint64_t handle = 0;
    if (api_->pipeline_register(api_->host_ctx, str(mod_id_), str(seam), phase, priority, flags,
                                cb, user_data, &handle) != FablexStatus_Ok) {
      return std::nullopt;
    }
    return handle;
  }

  /// Registers a standing constant contribution on `seam` (no callback overhead).
  std::optional<uint64_t> pipeline_constant(std::string_view seam, uint32_t phase, double value,
                                            double max_value = 0.0, int32_t priority = 0,
                                            uint32_t flags = 0) const {
    if (!FABLEX_HOST_HAS(api_, pipeline_constant)) return std::nullopt;
    uint64_t handle = 0;
    if (api_->pipeline_constant(api_->host_ctx, str(mod_id_), str(seam), phase, priority, flags,
                                value, max_value, &handle) != FablexStatus_Ok) {
      return std::nullopt;
    }
    return handle;
  }

  /// Removes a pipeline handler or constant registered by this plugin.
  FablexStatus pipeline_remove(uint64_t handle) const {
    if (!FABLEX_HOST_HAS(api_, pipeline_remove)) return FablexStatus_ErrNotFound;
    return api_->pipeline_remove(api_->host_ctx, str(mod_id_), handle);
  }

  // Implementation detail, public only so it can be tested.
  static std::optional<std::string> detail_find_top_level(std::string_view text,
                                                          std::string_view key) {
    size_t pos = 0;
    while (pos <= text.size()) {
      size_t eol = text.find('\n', pos);
      if (eol == std::string_view::npos) eol = text.size();
      std::string_view line = trim(text.substr(pos, eol - pos));
      pos = eol + 1;
      if (line.empty() || line.front() == '#') continue;
      if (line.front() == '[') break;  // a [table]: top-level keys are over
      const size_t eq = line.find('=');
      if (eq == std::string_view::npos || trim(line.substr(0, eq)) != key) continue;
      std::string_view value = trim(line.substr(eq + 1));
      if (!value.empty() && (value.front() == '"' || value.front() == '\'')) {
        const char q = value.front();
        const size_t close = value.find(q, 1);
        return std::string(value.substr(1, close == std::string_view::npos ? value.npos
                                                                            : close - 1));
      }
      const size_t hash = value.find('#');
      return std::string(trim(value.substr(0, hash)));
    }
    return std::nullopt;
  }

 private:
  static std::string_view trim(std::string_view s) {
    while (!s.empty() && (s.front() == ' ' || s.front() == '\t' || s.front() == '\r')) {
      s.remove_prefix(1);
    }
    while (!s.empty() && (s.back() == ' ' || s.back() == '\t' || s.back() == '\r')) {
      s.remove_suffix(1);
    }
    return s;
  }

  template <typename Call>
  static std::optional<std::string> read_buffer(Call call) {
    std::string out(256, '\0');
    for (int attempt = 0; attempt < 3; ++attempt) {
      size_t len = 0;
      const FablexStatus st =
          call(reinterpret_cast<uint8_t*>(out.data()), out.size(), &len);
      if (st == FablexStatus_Ok) {
        out.resize(len);
        return out;
      }
      if (st != FablexStatus_ErrBufferTooSmall) return std::nullopt;
      out.assign(len, '\0');
    }
    return std::nullopt;
  }

  static void on_event(void* user_data, FablexStr topic, FablexStr json) {
    try {
      (*static_cast<EventHandler*>(user_data))(view(topic), view(json));
    } catch (...) {
      // Never let an exception cross into FableExt.
    }
  }

  const FablexHostApi* api_ = nullptr;
  std::string_view mod_id_;
  std::vector<std::unique_ptr<EventHandler>> handlers_;
};

/// Base class for a plugin. Override what you need; FABLEX_PLUGIN wires it up.
class Plugin {
 public:
  virtual ~Plugin() = default;
  /// Called once after loading. Keep `host`: it stays valid until on_unload returns.
  virtual void on_register(Host& /*host*/) {}
  virtual void on_world_pre_init() {}
  virtual void on_world_ready() {}
  /// Every frame, with the frame time in seconds.
  virtual void on_tick(float /*dt_seconds*/) {}
  virtual void on_unload() {}

  Host& host() noexcept { return host_; }

 private:
  template <typename T>
  friend struct Entry;
  Host host_;
};

/// Glue behind FABLEX_PLUGIN. Not for direct use.
template <typename T>
struct Entry {
  static T& instance() {
    static T plugin;
    return plugin;
  }

  template <typename F>
  static FablexStatus guard(F&& f) noexcept {
    try {
      f();
      return FablexStatus_Ok;
    } catch (...) {
      return FablexStatus_ErrInternal;
    }
  }

  static FablexStatus on_register(void* ctx, const FablexHostApi* api) {
    auto* p = static_cast<T*>(ctx);
    return guard([&] {
      static_cast<Plugin*>(p)->host_ = Host(api, mod_id());
      p->on_register(static_cast<Plugin*>(p)->host_);
    });
  }
  static FablexStatus on_world_pre_init(void* ctx) {
    return guard([&] { static_cast<T*>(ctx)->on_world_pre_init(); });
  }
  static FablexStatus on_world_ready(void* ctx) {
    return guard([&] { static_cast<T*>(ctx)->on_world_ready(); });
  }
  static FablexStatus on_tick(void* ctx, float dt) {
    return guard([&] { static_cast<T*>(ctx)->on_tick(dt); });
  }
  static FablexStatus on_unload(void* ctx) {
    return guard([&] {
      auto* p = static_cast<T*>(ctx);
      p->on_unload();
      static_cast<Plugin*>(p)->host_ = Host();
    });
  }

  static std::string_view& mod_id() {
    static std::string_view id;
    return id;
  }

  static FablexStatus entry(const FablexHostApi* host, FablexPluginVTable* out,
                            std::string_view id) noexcept {
    if (host == nullptr || out == nullptr) return FablexStatus_ErrInvalidArg;
    // Same major version, and a table at least as long as the oldest one this header
    // supports (everything up to `log`). Newer functions are checked call by call.
    if (host->abi_major != FABLEX_ABI_MAJOR ||
        host->struct_size < offsetof(FablexHostApi, log) + sizeof(host->log)) {
      return FablexStatus_ErrAbiMismatch;
    }
    mod_id() = id;
    *out = FablexPluginVTable{};
    out->struct_size = sizeof(FablexPluginVTable);
    out->abi_major = FABLEX_ABI_MAJOR;
    out->abi_minor = FABLEX_ABI_MINOR;
    out->plugin_ctx = &instance();
    out->mod_id = str(id);
    out->on_register = &Entry::on_register;
    out->on_world_pre_init = &Entry::on_world_pre_init;
    out->on_world_ready = &Entry::on_world_ready;
    out->on_tick = &Entry::on_tick;
    out->on_unload = &Entry::on_unload;
    return FablexStatus_Ok;
  }
};

}  // namespace fablex

/// Exports `fablex_plugin_entry` for plugin class `Class` with mod ID `mod_id` (a string
/// literal equal to manifest.json's `mod_id`).
#define FABLEX_PLUGIN(Class, mod_id_literal)                                              \
  FABLEX_EXPORT FablexStatus fablex_plugin_entry(const FablexHostApi* host,              \
                                                 FablexPluginVTable* out) {              \
    return ::fablex::Entry<Class>::entry(host, out, mod_id_literal);                     \
  }

#endif  // FABLEX_HPP
