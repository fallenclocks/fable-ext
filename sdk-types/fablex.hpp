// fablex.hpp: a header-only C++17 wrapper over fablex_sdk.h for FableExt native plugins.
//
// SPDX-License-Identifier: MIT
//
// What it does for you:
//   - FABLEX_PLUGIN(MyPlugin, "my-mod") writes fablex_plugin_entry, checks the host's ABI
//     version and table size, and routes the callbacks to your class.
//   - fablex::Host wraps the entire FablexHostApi vtable: logging, events (with lambdas and
//     RAII unsubscribe guards), frame-thread marshaling, config, global and per-actor co-save,
//     capabilities, address IDs, typed field offsets, build info, detours (RAII HookGuard),
//     interop interfaces, actor leases (RAII LeaseGuard), morph channels, value pipelines
//     (RAII PipelineGuard), actuators, content records, shared contracts, keyboard and
//     mouse input, and domain queries.
//   - Every call checks that the running FableExt has that function (an older FableExt has a
//     shorter table), so a missing one fails cleanly instead of crashing.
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
#include <cstring>
#include <exception>
#include <functional>
#include <memory>
#include <optional>
#include <string>
#include <string_view>
#include <utility>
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

/// Resolved field offset and `FABLEX_VALUE_*` scalar type code from `Host::resolve_field_offset`.
struct FieldOffset {
  uint32_t offset = 0;
  uint32_t value_type = 0;

  /// Reads a typed value at `base + offset`. Caller must ensure `base` points to a valid
  /// object of the expected game type.
  template <typename T>
  T read(const void* base) const noexcept {
    T out{};
    std::memcpy(&out, static_cast<const uint8_t*>(base) + offset, sizeof(T));
    return out;
  }

  /// Writes a typed value at `base + offset`. Caller must ensure `base` points to a valid
  /// mutable object of the expected game type.
  template <typename T>
  void write(void* base, const T& value) const noexcept {
    std::memcpy(static_cast<uint8_t*>(base) + offset, &value, sizeof(T));
  }
};

/// Result of installing a detour via `Host::hook_install`.
struct HookInfo {
  const void* original = nullptr;
  uint64_t handle = 0;
};

/// Parameters for `Host::lease_acquire`.
struct LeaseSpec {
  std::string_view kind;
  uint64_t actor_id = 0;
  std::string_view key;
  uint32_t priority = 1;  // 0 = low, 1 = normal, 2 = high
  std::string_view tag;
  std::string_view intent;
};

/// Keyboard and mouse this frame, from `Host::input`. `state` has positions, movement and the
/// wheel; `events` has every key, button and wheel change in order.
struct InputFrame {
  FablexInputState state{};
  std::vector<FablexInputEvent> events;

  /// True while a key (a Win32 virtual-key code such as 'W' or VK_ESCAPE) is held.
  bool key_down(uint32_t vk) const noexcept {
    return vk < 256 && ((state.keys_down[vk / 64] >> (vk % 64)) & 1u) != 0;
  }
  /// True in the frame the key goes down, or comes up.
  bool key_pressed(uint32_t vk) const noexcept { return has(FABLEX_INPUT_EVENT_KEY_DOWN, vk); }
  bool key_released(uint32_t vk) const noexcept { return has(FABLEX_INPUT_EVENT_KEY_UP, vk); }

  /// True while a mouse button (`FABLEX_MOUSE_*`) is held.
  bool button_down(uint32_t button) const noexcept {
    return button < 32 && ((state.buttons_down >> button) & 1u) != 0;
  }
  /// True in the frame the button goes down, or comes up.
  bool button_pressed(uint32_t button) const noexcept {
    return has(FABLEX_INPUT_EVENT_BUTTON_DOWN, button);
  }
  bool button_released(uint32_t button) const noexcept {
    return has(FABLEX_INPUT_EVENT_BUTTON_UP, button);
  }

 private:
  bool has(uint32_t kind, uint32_t code) const noexcept {
    for (const FablexInputEvent& e : events) {
      if (e.kind == kind && e.code == code) return true;
    }
    return false;
  }
};

/// RAII handle that unsubscribes an event callback on destruction.
class EventSubscriptionGuard {
 public:
  EventSubscriptionGuard() = default;
  EventSubscriptionGuard(const FablexHostApi* api, std::string mod_id,
                         FablexCallbackHandle handle) noexcept
      : api_(api), mod_id_(std::move(mod_id)), handle_(handle) {}

  EventSubscriptionGuard(const EventSubscriptionGuard&) = delete;
  EventSubscriptionGuard& operator=(const EventSubscriptionGuard&) = delete;

  EventSubscriptionGuard(EventSubscriptionGuard&& other) noexcept
      : api_(other.api_), mod_id_(std::move(other.mod_id_)), handle_(other.handle_) {
    other.api_ = nullptr;
    other.handle_ = 0;
  }
  EventSubscriptionGuard& operator=(EventSubscriptionGuard&& other) noexcept {
    if (this != &other) {
      reset();
      api_ = other.api_;
      mod_id_ = std::move(other.mod_id_);
      handle_ = other.handle_;
      other.api_ = nullptr;
      other.handle_ = 0;
    }
    return *this;
  }
  ~EventSubscriptionGuard() { reset(); }

  FablexCallbackHandle handle() const noexcept { return handle_; }
  explicit operator bool() const noexcept { return api_ != nullptr && handle_ != 0; }

  FablexCallbackHandle disarm() noexcept {
    api_ = nullptr;
    FablexCallbackHandle h = handle_;
    handle_ = 0;
    return h;
  }

  void reset() noexcept {
    if (api_ != nullptr && handle_ != 0 && FABLEX_HOST_HAS(api_, unsubscribe_event)) {
      (void)api_->unsubscribe_event(api_->host_ctx, str(mod_id_), handle_);
    }
    api_ = nullptr;
    handle_ = 0;
  }

 private:
  const FablexHostApi* api_ = nullptr;
  std::string mod_id_;
  FablexCallbackHandle handle_ = 0;
};

/// RAII handle that removes a host-owned detour on destruction.
class HookGuard {
 public:
  HookGuard() = default;
  HookGuard(const FablexHostApi* api, std::string mod_id, HookInfo info) noexcept
      : api_(api), mod_id_(std::move(mod_id)), info_(info) {}

  HookGuard(const HookGuard&) = delete;
  HookGuard& operator=(const HookGuard&) = delete;

  HookGuard(HookGuard&& other) noexcept
      : api_(other.api_), mod_id_(std::move(other.mod_id_)), info_(other.info_) {
    other.api_ = nullptr;
    other.info_ = HookInfo{};
  }
  HookGuard& operator=(HookGuard&& other) noexcept {
    if (this != &other) {
      reset();
      api_ = other.api_;
      mod_id_ = std::move(other.mod_id_);
      info_ = other.info_;
      other.api_ = nullptr;
      other.info_ = HookInfo{};
    }
    return *this;
  }
  ~HookGuard() { reset(); }

  const void* original() const noexcept { return info_.original; }
  uint64_t handle() const noexcept { return info_.handle; }
  explicit operator bool() const noexcept { return api_ != nullptr && info_.handle != 0; }

  HookInfo disarm() noexcept {
    api_ = nullptr;
    HookInfo out = info_;
    info_ = HookInfo{};
    return out;
  }

  void reset() noexcept {
    if (api_ != nullptr && info_.handle != 0 && FABLEX_HOST_HAS(api_, hook_remove)) {
      (void)api_->hook_remove(api_->host_ctx, str(mod_id_), info_.handle);
    }
    api_ = nullptr;
    info_ = HookInfo{};
  }

 private:
  const FablexHostApi* api_ = nullptr;
  std::string mod_id_;
  HookInfo info_{};
};

/// RAII handle that releases an acquired actor/world lease on destruction.
class LeaseGuard {
 public:
  LeaseGuard() = default;
  LeaseGuard(const FablexHostApi* api, std::string mod_id, uint64_t token) noexcept
      : api_(api), mod_id_(std::move(mod_id)), token_(token) {}

  LeaseGuard(const LeaseGuard&) = delete;
  LeaseGuard& operator=(const LeaseGuard&) = delete;

  LeaseGuard(LeaseGuard&& other) noexcept
      : api_(other.api_), mod_id_(std::move(other.mod_id_)), token_(other.token_) {
    other.api_ = nullptr;
    other.token_ = 0;
  }
  LeaseGuard& operator=(LeaseGuard&& other) noexcept {
    if (this != &other) {
      reset();
      api_ = other.api_;
      mod_id_ = std::move(other.mod_id_);
      token_ = other.token_;
      other.api_ = nullptr;
      other.token_ = 0;
    }
    return *this;
  }
  ~LeaseGuard() { reset(); }

  uint64_t token() const noexcept { return token_; }
  explicit operator bool() const noexcept { return api_ != nullptr && token_ != 0; }

  uint64_t disarm() noexcept {
    api_ = nullptr;
    uint64_t t = token_;
    token_ = 0;
    return t;
  }

  void reset() noexcept {
    if (api_ != nullptr && token_ != 0 && FABLEX_HOST_HAS(api_, lease_release)) {
      (void)api_->lease_release(api_->host_ctx, str(mod_id_), token_);
    }
    api_ = nullptr;
    token_ = 0;
  }

 private:
  const FablexHostApi* api_ = nullptr;
  std::string mod_id_;
  uint64_t token_ = 0;
};

/// RAII handle that removes a pipeline handler or constant on destruction.
class PipelineGuard {
 public:
  PipelineGuard() = default;
  PipelineGuard(const FablexHostApi* api, std::string mod_id, uint64_t handle) noexcept
      : api_(api), mod_id_(std::move(mod_id)), handle_(handle) {}

  PipelineGuard(const PipelineGuard&) = delete;
  PipelineGuard& operator=(const PipelineGuard&) = delete;

  PipelineGuard(PipelineGuard&& other) noexcept
      : api_(other.api_), mod_id_(std::move(other.mod_id_)), handle_(other.handle_) {
    other.api_ = nullptr;
    other.handle_ = 0;
  }
  PipelineGuard& operator=(PipelineGuard&& other) noexcept {
    if (this != &other) {
      reset();
      api_ = other.api_;
      mod_id_ = std::move(other.mod_id_);
      handle_ = other.handle_;
      other.api_ = nullptr;
      other.handle_ = 0;
    }
    return *this;
  }
  ~PipelineGuard() { reset(); }

  uint64_t handle() const noexcept { return handle_; }
  explicit operator bool() const noexcept { return api_ != nullptr && handle_ != 0; }

  uint64_t disarm() noexcept {
    api_ = nullptr;
    uint64_t h = handle_;
    handle_ = 0;
    return h;
  }

  void reset() noexcept {
    if (api_ != nullptr && handle_ != 0 && FABLEX_HOST_HAS(api_, pipeline_remove)) {
      (void)api_->pipeline_remove(api_->host_ctx, str(mod_id_), handle_);
    }
    api_ = nullptr;
    handle_ = 0;
  }

 private:
  const FablexHostApi* api_ = nullptr;
  std::string mod_id_;
  uint64_t handle_ = 0;
};

class Host {
 public:
  Host() = default;
  Host(const FablexHostApi* api, std::string_view mod_id) : api_(api), mod_id_(mod_id) {}

  /// The C host table, for direct C ABI interop.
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

  // ---- events & frame-thread marshaling -----------------------------------------------

  /// Sends a JSON payload to every subscriber of `topic`, Lua or native.
  FablexStatus emit(std::string_view topic, std::string_view json = "null") const {
    if (!FABLEX_HOST_HAS(api_, emit_event)) return FablexStatus_ErrNotFound;
    return api_->emit_event(api_->host_ctx, str(mod_id_), str(topic), str(json));
  }

  using EventHandler = std::function<void(std::string_view topic, std::string_view json)>;

  /// Calls `handler` for each event on `topic` (`"*"` for all). The handler lives as long
  /// as this Host; keep the Host (FABLEX_PLUGIN does) for the plugin's lifetime.
  FablexStatus subscribe(std::string_view topic, EventHandler handler,
                         FablexCallbackHandle* out_handle = nullptr) {
    if (!FABLEX_HOST_HAS(api_, subscribe_event)) return FablexStatus_ErrNotFound;
    handlers_.push_back(std::make_unique<EventHandler>(std::move(handler)));
    FablexCallbackHandle handle{};
    const FablexStatus st =
        api_->subscribe_event(api_->host_ctx, str(mod_id_), str(topic), &Host::on_event,
                              handlers_.back().get(), &handle);
    if (st != FablexStatus_Ok) {
      handlers_.pop_back();
    } else if (out_handle != nullptr) {
      *out_handle = handle;
    }
    return st;
  }

  /// Subscribes `handler` to `topic` and returns an RAII guard that unsubscribes on drop.
  std::optional<EventSubscriptionGuard> subscribe_scoped(std::string_view topic,
                                                         EventHandler handler) {
    FablexCallbackHandle handle{};
    if (subscribe(topic, std::move(handler), &handle) != FablexStatus_Ok) {
      return std::nullopt;
    }
    return EventSubscriptionGuard(api_, std::string(mod_id_), handle);
  }

  /// Cancels an active event subscription owned by this mod.
  FablexStatus unsubscribe(FablexCallbackHandle handle) const {
    if (!FABLEX_HOST_HAS(api_, unsubscribe_event)) return FablexStatus_ErrNotFound;
    return api_->unsubscribe_event(api_->host_ctx, str(mod_id_), handle);
  }

  /// Schedules `task` to run once on FableExt's active frame thread on the next tick.
  /// Safe to call from detour or background worker threads.
  FablexStatus run_on_frame_thread(std::function<void()> task) const {
    if (!FABLEX_HOST_HAS(api_, run_on_frame_thread)) return FablexStatus_ErrNotFound;
    auto* boxed = new std::function<void()>(std::move(task));
    const FablexStatus st = api_->run_on_frame_thread(api_->host_ctx, str(mod_id_),
                                                      &Host::on_frame_task, boxed);
    if (st != FablexStatus_Ok) {
      delete boxed;
    }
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

  /// A scalar `key = value` from config_toml(), as written (strings without quotes).
  /// Supports both top-level keys (`"greeting"`) and dotted table keys (`"general.enabled"`
  /// under `[general]`). Parse config_toml() yourself for arrays or inline tables.
  std::optional<std::string> config_value(std::string_view key) const {
    const auto text = config_toml();
    if (!text) return std::nullopt;
    return detail_find_key(*text, key);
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

  // ---- co-save (global & per-actor) ---------------------------------------------------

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

  /// Bytes stored for persistent actor `actor_id` under `key`, if any.
  std::optional<std::string> cosave_actor_get(uint64_t actor_id, std::string_view key) const {
    if (!FABLEX_HOST_HAS(api_, cosave_actor_get)) return std::nullopt;
    return read_buffer([&](uint8_t* buf, size_t cap, size_t* len) {
      return api_->cosave_actor_get(api_->host_ctx, str(mod_id_), actor_id, str(key), buf, cap,
                                    len);
    });
  }

  FablexStatus cosave_actor_set(uint64_t actor_id, std::string_view key,
                                std::string_view bytes) const {
    if (!FABLEX_HOST_HAS(api_, cosave_actor_set)) return FablexStatus_ErrNotFound;
    const FablexBytes value{reinterpret_cast<const uint8_t*>(bytes.data()), bytes.size()};
    return api_->cosave_actor_set(api_->host_ctx, str(mod_id_), actor_id, str(key), value);
  }

  FablexStatus cosave_actor_delete(uint64_t actor_id, std::string_view key) const {
    if (!FABLEX_HOST_HAS(api_, cosave_actor_delete)) return FablexStatus_ErrNotFound;
    return api_->cosave_actor_delete(api_->host_ctx, str(mod_id_), actor_id, str(key));
  }

  // ---- capabilities, build info, domains, addresses & hooks ---------------------------

  /// True when the running FableExt and game build offer `name` (e.g. "actors.events").
  bool has_capability(std::string_view name) const {
    return FABLEX_HOST_HAS(api_, has_capability) &&
           api_->has_capability(api_->host_ctx, str(name));
  }

  /// Running game build info as UTF-8 JSON (`steam_app_id`, `steam_build_id`, `exe_version`, ...).
  std::optional<std::string> build_info_json() const {
    if (!FABLEX_HOST_HAS(api_, get_build_info)) return std::nullopt;
    return read_buffer([&](uint8_t* buf, size_t cap, size_t* len) {
      return api_->get_build_info(api_->host_ctx, buf, cap, len);
    });
  }

  /// Queries an optional `0.x-experimental` domain vtable (`NULL` when unavailable).
  const void* query_domain(uint32_t domain_id, uint32_t min_version) const {
    if (!FABLEX_HOST_HAS(api_, query_domain)) return nullptr;
    return api_->query_domain(api_->host_ctx, domain_id, min_version);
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

  /// Byte offset of a `field_offset` ID (e.g. "character.health") on the running build.
  std::optional<uint32_t> resolve_field(std::string_view id) const {
    const auto info = resolve_field_offset(id);
    if (!info) return std::nullopt;
    return info->offset;
  }

  /// Byte offset and `FABLEX_VALUE_*` scalar type code for a `field_offset` ID.
  std::optional<FieldOffset> resolve_field_offset(std::string_view id) const {
    if (!FABLEX_HOST_HAS(api_, resolve_field)) return std::nullopt;
    FieldOffset out{};
    if (api_->resolve_field(api_->host_ctx, str(mod_id_), str(id), &out.offset, &out.value_type) !=
        FablexStatus_Ok) {
      return std::nullopt;
    }
    return out;
  }

  /// Installs a host-owned detour on `target`, returning `{original, handle}` on success.
  std::optional<HookInfo> hook_install(uint64_t target, const void* detour) const {
    if (!FABLEX_HOST_HAS(api_, hook_install)) return std::nullopt;
    HookInfo info{};
    if (api_->hook_install(api_->host_ctx, str(mod_id_), target, detour, &info.original,
                           &info.handle) != FablexStatus_Ok) {
      return std::nullopt;
    }
    return info;
  }

  /// Installs a host-owned detour and returns an RAII guard that removes it on destruction.
  std::optional<HookGuard> hook_install_scoped(uint64_t target, const void* detour) const {
    const auto info = hook_install(target, detour);
    if (!info) return std::nullopt;
    return HookGuard(api_, std::string(mod_id_), *info);
  }

  /// Removes a detour installed by this mod.
  FablexStatus hook_remove(uint64_t handle) const {
    if (!FABLEX_HOST_HAS(api_, hook_remove)) return FablexStatus_ErrNotFound;
    return api_->hook_remove(api_->host_ctx, str(mod_id_), handle);
  }

  // ---- framework interop --------------------------------------------------------------

  /// Handler invoked for `provide_interface(name, version, handler)`. Return `std::nullopt`
  /// for unknown methods (`FablexStatus_ErrNotFound`), or a UTF-8 JSON string result.
  using InterfaceHandler =
      std::function<std::optional<std::string>(std::string_view method, std::string_view args_json)>;

  /// Publishes `<mod_id>/<name>` with a raw C invoke callback and optional raw native vtable.
  FablexStatus provide_interface(std::string_view name, std::string_view version,
                                 FablexInterfaceInvokeFn invoke_fn, void* invoke_ctx = nullptr,
                                 const void* raw_vtable = nullptr) const {
    if (!FABLEX_HOST_HAS(api_, provide_interface)) return FablexStatus_ErrNotFound;
    return api_->provide_interface(api_->host_ctx, str(mod_id_), str(name), str(version),
                                   invoke_fn, invoke_ctx, raw_vtable);
  }

  /// Publishes `<mod_id>/<name>` backed by an exception-safe C++ lambda/std::function.
  FablexStatus provide_interface(std::string_view name, std::string_view version,
                                 InterfaceHandler handler, const void* raw_vtable = nullptr) {
    if (!FABLEX_HOST_HAS(api_, provide_interface)) return FablexStatus_ErrNotFound;
    auto slot = std::make_unique<InterfaceSlot>();
    slot->handler = std::move(handler);
    const FablexStatus st = api_->provide_interface(api_->host_ctx, str(mod_id_), str(name),
                                                    str(version), &Host::on_interface_invoke,
                                                    slot.get(), raw_vtable);
    if (st == FablexStatus_Ok) {
      interface_handlers_.push_back(std::move(slot));
    }
    return st;
  }

  /// Looks up a native provider's raw vtable (`NULL` if absent or version mismatch).
  template <typename T = void>
  const T* query_interface(std::string_view full_name, std::string_view version_req = "") const {
    if (!FABLEX_HOST_HAS(api_, query_interface)) return nullptr;
    return static_cast<const T*>(
        api_->query_interface(api_->host_ctx, str(full_name), str(version_req)));
  }

  /// Calls `method` on `<provider_mod>/<name>` with JSON `args_json`, returning the JSON result.
  std::optional<std::string> call_interface(std::string_view full_name,
                                            std::string_view version_req, std::string_view method,
                                            std::string_view args_json = "{}") const {
    if (!FABLEX_HOST_HAS(api_, call_interface)) return std::nullopt;
    return read_buffer([&](uint8_t* buf, size_t cap, size_t* len) {
      return api_->call_interface(api_->host_ctx, str(mod_id_), str(full_name), str(version_req),
                                  str(method), str(args_json), buf, cap, len);
    });
  }

  // ---- actor control leases -----------------------------------------------------------

  using LeaseReleaseHandler = std::function<void(uint64_t token, std::string_view event_json)>;

  /// Acquires an exclusive lease and returns an RAII `LeaseGuard` that releases it on drop.
  std::optional<LeaseGuard> lease_acquire(const LeaseSpec& spec,
                                          LeaseReleaseHandler on_release = {},
                                          FablexStatus* out_status = nullptr) {
    if (!FABLEX_HOST_HAS(api_, lease_acquire)) {
      if (out_status != nullptr) *out_status = FablexStatus_ErrNotFound;
      return std::nullopt;
    }
    std::unique_ptr<LeaseReleaseHandler> slot;
    FablexLeaseReleasedFn cb = nullptr;
    void* ud = nullptr;
    if (on_release) {
      slot = std::make_unique<LeaseReleaseHandler>(std::move(on_release));
      cb = &Host::on_lease_released;
      ud = slot.get();
    }
    uint64_t token = 0;
    const FablexStatus st =
        api_->lease_acquire(api_->host_ctx, str(mod_id_), str(spec.kind), spec.actor_id,
                            str(spec.key), spec.priority, str(spec.tag), str(spec.intent), cb, ud,
                            &token);
    if (out_status != nullptr) *out_status = st;
    if (st != FablexStatus_Ok) return std::nullopt;
    if (slot) lease_handlers_.push_back(std::move(slot));
    return LeaseGuard(api_, std::string(mod_id_), token);
  }

  /// Releases lease `token` owned by this mod.
  FablexStatus lease_release(uint64_t token) const {
    if (!FABLEX_HOST_HAS(api_, lease_release)) return FablexStatus_ErrNotFound;
    return api_->lease_release(api_->host_ctx, str(mod_id_), token);
  }

  /// Returns JSON describing the current holder of `(kind, actor_id, key)`, or `std::nullopt`.
  std::optional<std::string> lease_check(std::string_view kind, uint64_t actor_id = 0,
                                         std::string_view key = "") const {
    if (!FABLEX_HOST_HAS(api_, lease_check)) return std::nullopt;
    return read_buffer([&](uint8_t* buf, size_t cap, size_t* len) {
      return api_->lease_check(api_->host_ctx, str(mod_id_), str(kind), actor_id, str(key), buf,
                               cap, len);
    });
  }

  // ---- morph channels -----------------------------------------------------------------

  FablexStatus morph_set(uint64_t actor_id, std::string_view channel, float value,
                         float over_seconds = 0.0f, uint32_t flags = 0,
                         uint32_t* out_status = nullptr) const {
    if (!FABLEX_HOST_HAS(api_, morph_set)) return FablexStatus_ErrNotFound;
    return api_->morph_set(api_->host_ctx, str(mod_id_), actor_id, str(channel), value,
                           over_seconds, flags, out_status);
  }

  std::optional<float> morph_get(uint64_t actor_id, std::string_view channel) const {
    if (!FABLEX_HOST_HAS(api_, morph_get)) return std::nullopt;
    float value = 0.0f;
    if (api_->morph_get(api_->host_ctx, str(mod_id_), actor_id, str(channel), &value) !=
        FablexStatus_Ok) {
      return std::nullopt;
    }
    return value;
  }

  std::optional<float> morph_value(uint64_t actor_id, std::string_view channel) const {
    if (!FABLEX_HOST_HAS(api_, morph_value)) return std::nullopt;
    float value = 0.0f;
    if (api_->morph_value(api_->host_ctx, str(mod_id_), actor_id, str(channel), &value) !=
        FablexStatus_Ok) {
      return std::nullopt;
    }
    return value;
  }

  FablexStatus morph_clear(uint64_t actor_id, std::string_view channel = "") const {
    if (!FABLEX_HOST_HAS(api_, morph_clear)) return FablexStatus_ErrNotFound;
    return api_->morph_clear(api_->host_ctx, str(mod_id_), actor_id, str(channel));
  }

  // ---- value pipelines & actuators (ABI 0.3) ------------------------------------------

  /// Safe evaluation context passed to C++ lambda pipeline handlers.
  /// Owns any veto reason string inside the Host slot so `veto_reason` never dangles.
  class PipelineEval {
   public:
    std::string_view seam;
    double base_value = 0.0;
    double final_value = 0.0;
    std::string_view context_json;

    void contribute(double val) noexcept {
      out_->contributed = true;
      out_->value = val;
    }

    void clamp(std::optional<double> min_val, std::optional<double> max_val) noexcept {
      out_->contributed = true;
      uint32_t mask = 0;
      if (min_val.has_value()) {
        mask |= FABLEX_PIPELINE_CLAMP_HAS_MIN;
        out_->clamp_min = *min_val;
      }
      if (max_val.has_value()) {
        mask |= FABLEX_PIPELINE_CLAMP_HAS_MAX;
        out_->clamp_max = *max_val;
      }
      out_->clamp_mask = mask;
    }

    void veto(std::string reason) {
      *veto_buf_ = std::move(reason);
      out_->veto = true;
      out_->veto_reason = str(*veto_buf_);
    }

   private:
    friend class Host;
    PipelineEval(std::string_view s, double b, double f, std::string_view c,
                 FablexPipelineOutput* o, std::string* vb) noexcept
        : seam(s), base_value(b), final_value(f), context_json(c), out_(o), veto_buf_(vb) {}
    FablexPipelineOutput* out_;
    std::string* veto_buf_;
  };

  using PipelineHandler = std::function<void(PipelineEval&)>;

  /// Registers a raw C pipeline callback for `phase` (`FABLEX_PIPELINE_PHASE_*`) on `seam`.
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

  /// Registers an exception-safe C++ lambda/std::function pipeline handler on `seam`.
  /// Exceptions thrown inside `handler` are caught before crossing into FableExt, and
  /// strings passed to `PipelineEval::veto` stay alive across callback return.
  std::optional<uint64_t> pipeline_register(std::string_view seam, uint32_t phase,
                                            PipelineHandler handler, int32_t priority = 0,
                                            uint32_t flags = 0) {
    if (!FABLEX_HOST_HAS(api_, pipeline_register)) return std::nullopt;
    auto slot = std::make_unique<PipelineSlot>();
    slot->handler = std::move(handler);
    uint64_t handle = 0;
    const FablexStatus st =
        api_->pipeline_register(api_->host_ctx, str(mod_id_), str(seam), phase, priority, flags,
                                &Host::on_pipeline, slot.get(), &handle);
    if (st != FablexStatus_Ok) return std::nullopt;
    pipeline_handlers_.push_back(std::move(slot));
    return handle;
  }

  /// Registers a C++ pipeline handler with an RAII `PipelineGuard`.
  std::optional<PipelineGuard> pipeline_register_scoped(std::string_view seam, uint32_t phase,
                                                        PipelineHandler handler,
                                                        int32_t priority = 0, uint32_t flags = 0) {
    const auto h = pipeline_register(seam, phase, std::move(handler), priority, flags);
    if (!h) return std::nullopt;
    return PipelineGuard(api_, std::string(mod_id_), *h);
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

  /// Registers a standing constant contribution with an RAII `PipelineGuard`.
  std::optional<PipelineGuard> pipeline_constant_scoped(std::string_view seam, uint32_t phase,
                                                        double value, double max_value = 0.0,
                                                        int32_t priority = 0,
                                                        uint32_t flags = 0) const {
    const auto h = pipeline_constant(seam, phase, value, max_value, priority, flags);
    if (!h) return std::nullopt;
    return PipelineGuard(api_, std::string(mod_id_), *h);
  }

  /// Removes a pipeline handler or constant registered by this plugin.
  FablexStatus pipeline_remove(uint64_t handle) const {
    if (!FABLEX_HOST_HAS(api_, pipeline_remove)) return FablexStatus_ErrNotFound;
    return api_->pipeline_remove(api_->host_ctx, str(mod_id_), handle);
  }

  /// Invokes a named actuator (`AdjustGold`, `SpawnItem`, `ModifyStat`, `SetNpcAttitude`,
  /// `ShowToast`, `PlayStockEmote`, `SetWorldFlag`, `RegisterInteractPrompt`) and returns
  /// the UTF-8 JSON `ActuatorOutcome`.
  std::optional<std::string> actuate(std::string_view name,
                                     std::string_view args_json = "{}") const {
    if (!FABLEX_HOST_HAS(api_, actuate)) return std::nullopt;
    return read_buffer([&](uint8_t* buf, size_t cap, size_t* len) {
      return api_->actuate(api_->host_ctx, str(mod_id_), str(name), str(args_json), buf, cap, len);
    });
  }

  // ---- content records & shared contracts ---------------------------------------------

  /// Reads one content record (`content/*.json`) as UTF-8 JSON, or `std::nullopt` if absent.
  std::optional<std::string> content_get(std::string_view id) const {
    if (!FABLEX_HOST_HAS(api_, content_get)) return std::nullopt;
    return read_buffer([&](uint8_t* buf, size_t cap, size_t* len) {
      return api_->content_get(api_->host_ctx, str(id), buf, cap, len);
    });
  }

  /// Lists content record IDs as a UTF-8 JSON string array. `filter_json` may be empty or
  /// a JSON object containing optional `kind`, `mod`, and `ext` string filters.
  std::optional<std::string> content_list(std::string_view filter_json = "") const {
    if (!FABLEX_HOST_HAS(api_, content_list)) return std::nullopt;
    return read_buffer([&](uint8_t* buf, size_t cap, size_t* len) {
      return api_->content_list(api_->host_ctx, str(filter_json), buf, cap, len);
    });
  }

  /// Queries a shared multi-provider contract and returns the gathered UTF-8 JSON result.
  std::optional<std::string> contract_ask(std::string_view name,
                                          std::string_view query_json = "",
                                          std::string_view default_gather = "") const {
    if (!FABLEX_HOST_HAS(api_, contract_ask)) return std::nullopt;
    return read_buffer([&](uint8_t* buf, size_t cap, size_t* len) {
      return api_->contract_ask(api_->host_ctx, str(mod_id_), str(name), str(query_json),
                                str(default_gather), buf, cap, len);
    });
  }

  /// Lists active shared contracts as a UTF-8 JSON array (`[{"name","gather","providers"}]`).
  std::optional<std::string> contract_list() const {
    if (!FABLEX_HOST_HAS(api_, contract_list)) return std::nullopt;
    return read_buffer([&](uint8_t* buf, size_t cap, size_t* len) {
      return api_->contract_list(api_->host_ctx, buf, cap, len);
    });
  }

  /// Keyboard and mouse this frame. Empty when there is no input to read: the overlay is off,
  /// no frame has been drawn yet, or this FableExt is older. Call it from `on_tick`.
  std::optional<InputFrame> input() const {
    if (!FABLEX_HOST_HAS(api_, input_events)) return std::nullopt;
    InputFrame frame;
    frame.state.struct_size = sizeof(FablexInputState);
    if (api_->input_state(api_->host_ctx, str(mod_id_), &frame.state) != FablexStatus_Ok) {
      return std::nullopt;
    }
    size_t count = 0;
    FablexStatus st = api_->input_events(api_->host_ctx, str(mod_id_), nullptr, 0, &count);
    if (st == FablexStatus_ErrBufferTooSmall) {
      frame.events.resize(count);
      st = api_->input_events(api_->host_ctx, str(mod_id_), frame.events.data(),
                              frame.events.size(), &count);
    }
    if (st != FablexStatus_Ok) return std::nullopt;
    return frame;
  }

  /// Keeps `devices` (`FABLEX_INPUT_KEYBOARD | FABLEX_INPUT_MOUSE`, optionally with
  /// `FABLEX_INPUT_HIDE_CURSOR`) from the game until the next call; `0` gives them back.
  FablexStatus capture_input(uint32_t devices) const {
    if (!FABLEX_HOST_HAS(api_, input_capture)) return FablexStatus_ErrNotFound;
    return api_->input_capture(api_->host_ctx, str(mod_id_), devices);
  }

  /// Gives the game its input back.
  FablexStatus release_input() const { return capture_input(0); }

  // Implementation detail, public only so it can be tested.
  static std::optional<std::string> detail_find_top_level(std::string_view text,
                                                          std::string_view key) {
    return detail_find_key(text, key);
  }

  // Finds either a top-level `key = value` or a dotted `section.key` inside `[section]`.
  static std::optional<std::string> detail_find_key(std::string_view text,
                                                    std::string_view key) {
    std::string_view want_section;
    std::string_view want_leaf = key;
    const size_t dot = key.rfind('.');
    if (dot != std::string_view::npos) {
      want_section = key.substr(0, dot);
      want_leaf = key.substr(dot + 1);
    }
    std::string_view current_section;
    size_t pos = 0;
    while (pos <= text.size()) {
      size_t eol = text.find('\n', pos);
      if (eol == std::string_view::npos) eol = text.size();
      std::string_view line = trim(text.substr(pos, eol - pos));
      pos = eol + 1;
      if (line.empty() || line.front() == '#') continue;
      if (line.front() == '[') {
        if (line.size() >= 2 && line[1] == '[') {
          // Array of tables (`[[...]]`): not a plain scalar section.
          current_section = "\x01";
          continue;
        }
        const size_t close = line.find(']');
        if (close == std::string_view::npos) continue;
        current_section = trim(line.substr(1, close - 1));
        continue;
      }
      if (current_section != want_section) continue;
      const size_t eq = line.find('=');
      if (eq == std::string_view::npos || trim(line.substr(0, eq)) != want_leaf) continue;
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

  struct PipelineSlot {
    PipelineHandler handler;
    std::string last_veto;
  };

  struct InterfaceSlot {
    InterfaceHandler handler;
    std::string cached_key;
    std::string cached_result;
    bool has_cache = false;
  };

  static void on_event(void* user_data, FablexStr topic, FablexStr json) {
    try {
      (*static_cast<EventHandler*>(user_data))(view(topic), view(json));
    } catch (...) {
      // Never let an exception cross into FableExt.
    }
  }

  static void on_frame_task(void* user_data) {
    if (user_data == nullptr) return;
    std::unique_ptr<std::function<void()>> task(static_cast<std::function<void()>*>(user_data));
    try {
      if (*task) (*task)();
    } catch (...) {
      // Never let an exception cross into FableExt.
    }
  }

  static void on_lease_released(void* user_data, uint64_t token, FablexStr event_json) {
    if (user_data == nullptr) return;
    try {
      (*static_cast<LeaseReleaseHandler*>(user_data))(token, view(event_json));
    } catch (...) {
      // Never let an exception cross into FableExt.
    }
  }

  static FablexStatus on_interface_invoke(void* invoke_ctx, FablexStr method, FablexStr args_json,
                                          uint8_t* out_buf, size_t buf_cap, size_t* out_len) {
    if (invoke_ctx == nullptr || out_len == nullptr) return FablexStatus_ErrInvalidArg;
    auto* slot = static_cast<InterfaceSlot*>(invoke_ctx);
    try {
      const std::string_view m = view(method);
      const std::string_view a = view(args_json);
      std::string key;
      key.reserve(m.size() + 1 + a.size());
      key.append(m);
      key.push_back('\0');
      key.append(a);
      if (!slot->has_cache || slot->cached_key != key) {
        auto res = slot->handler(m, a);
        if (!res.has_value()) {
          slot->has_cache = false;
          return FablexStatus_ErrNotFound;
        }
        slot->cached_key = std::move(key);
        slot->cached_result = std::move(*res);
        slot->has_cache = true;
      }
      *out_len = slot->cached_result.size();
      if (out_buf == nullptr || buf_cap < slot->cached_result.size()) {
        return FablexStatus_ErrBufferTooSmall;
      }
      if (!slot->cached_result.empty()) {
        std::memcpy(out_buf, slot->cached_result.data(), slot->cached_result.size());
      }
      slot->has_cache = false;
      return FablexStatus_Ok;
    } catch (...) {
      slot->has_cache = false;
      return FablexStatus_ErrInternal;
    }
  }

  static void on_pipeline(void* user_data, FablexStr seam, double base_value, double final_value,
                          FablexStr context_json, FablexPipelineOutput* out) {
    if (user_data == nullptr || out == nullptr) return;
    *out = FablexPipelineOutput{};
    auto* slot = static_cast<PipelineSlot*>(user_data);
    try {
      PipelineEval eval(view(seam), base_value, final_value, view(context_json), out,
                        &slot->last_veto);
      slot->handler(eval);
    } catch (...) {
      // Never let an exception cross into FableExt; drop partial contributions on throw.
      *out = FablexPipelineOutput{};
    }
  }

  const FablexHostApi* api_ = nullptr;
  std::string_view mod_id_;
  std::vector<std::unique_ptr<EventHandler>> handlers_;
  std::vector<std::unique_ptr<PipelineSlot>> pipeline_handlers_;
  std::vector<std::unique_ptr<InterfaceSlot>> interface_handlers_;
  std::vector<std::unique_ptr<LeaseReleaseHandler>> lease_handlers_;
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
    } catch (const std::exception& e) {
      log_exception(e.what());
    } catch (...) {
      log_exception("not a std::exception");
    }
    return FablexStatus_ErrInternal;
  }

  /// FableExt only sees a failed status, so the plugin logs what was thrown.
  static void log_exception(const char* what) noexcept {
    try {
      const Host& host = static_cast<Plugin&>(instance()).host_;
      if (host.valid()) host.error(std::string("uncaught C++ exception: ") + what);
    } catch (...) {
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
    // Validate struct_size and ABI compatibility BEFORE calling instance() so static plugin
    // constructors never execute against an incompatible host. While ABI major is 0, every
    // minor version is breaking and must match exactly; for major >= 1, host minor >= plugin minor.
    const bool minor_ok = (FABLEX_ABI_MAJOR == 0) ? (host->abi_minor == FABLEX_ABI_MINOR)
                                                  : (host->abi_minor >= FABLEX_ABI_MINOR);
    if (host->struct_size < offsetof(FablexHostApi, log) + sizeof(host->log) ||
        host->abi_major != FABLEX_ABI_MAJOR || !minor_ok) {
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
