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
//     FableExt: what a callback throws is written to the log, and callbacks that return a
//     status return FablexStatus_ErrInternal.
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

#include <atomic>
#include <cmath>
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
#define FABLEX_LOCAL
#else
#define FABLEX_EXPORT extern "C" __attribute__((visibility("default")))
/// Keeps a function's static variables to this library. Without it, two plugins whose classes
/// have the same name would share them on Linux.
#define FABLEX_LOCAL __attribute__((visibility("hidden")))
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

// Implementation details of the classes below. Not for direct use.
namespace detail {

using EndFn = FablexStatus (*)(void*, FablexStr, uint64_t);

/// Ends the registration `id` of a guard. FableExt allows that on the frame thread only, so on
/// any other thread it happens at the start of the next frame.
inline void end_registration(const FablexHostApi* api, const std::string& mod_id, EndFn end,
                             uint64_t id) noexcept {
  if (end(api->host_ctx, str(mod_id), id) != FablexStatus_ErrConflict ||
      !FABLEX_HOST_HAS(api, run_on_frame_thread)) {
    return;
  }
  struct Task {
    const FablexHostApi* api;
    std::string mod_id;
    EndFn end;
    uint64_t id;
  };
  try {
    auto task = std::make_unique<Task>(Task{api, mod_id, end, id});
    const FablexFrameTaskFn run = [](void* data) {
      const std::unique_ptr<Task> t(static_cast<Task*>(data));
      (void)t->end(t->api->host_ctx, str(t->mod_id), t->id);
    };
    if (api->run_on_frame_thread(api->host_ctx, str(mod_id), run, task.get()) ==
        FablexStatus_Ok) {
      (void)task.release();
    }
  } catch (...) {
    // Out of memory: FableExt ends the registration when the plugin unloads.
  }
}

/// Runs a handler for FableExt and logs what it throws, because an exception must not cross into
/// FableExt and would otherwise go unseen.
class CallbackSite {
 public:
  CallbackSite(const FablexHostApi* api, std::string_view mod_id, std::string what)
      : api_(api), mod_id_(mod_id), what_(std::move(what)) {}

  /// False when `body` threw.
  template <typename Body>
  bool run(Body&& body) noexcept {
    try {
      body();
      return true;
    } catch (const std::exception& e) {
      report(e.what());
    } catch (...) {
      report("not a std::exception");
    }
    return false;
  }

 private:
  void report(const char* thrown) noexcept {
    // A handler that throws each frame would fill the log: the 1st to 3rd time, then the 4th,
    // 8th, 16th and so on.
    const uint32_t count = ++failures_;
    if ((count > 3 && (count & (count - 1)) != 0) || !FABLEX_HOST_HAS(api_, log)) return;
    try {
      std::string message = what_ + " threw an exception: " + thrown;
      if (count > 3) message += " (" + std::to_string(count) + " times so far)";
      (void)api_->log(api_->host_ctx, str(mod_id_), FablexLogLevel_Error, str(message));
    } catch (...) {
    }
  }

  const FablexHostApi* api_;
  std::string mod_id_;
  std::string what_;
  std::atomic<uint32_t> failures_{0};
};

/// Finds one value in TOML text. Reads only what `Host::config_value` needs.
class TomlFinder {
 public:
  explicit TomlFinder(std::string_view text) noexcept : text_(text) {}

  /// The value of `key` or `section.key`: a string without its quotes and escapes, anything else
  /// as written.
  std::optional<std::string> find(std::string_view want) {
    std::string section;
    bool in_table_array = false;  // `[[...]]` has many values for one key
    while (skip_to_item()) {
      if (take('[')) {
        in_table_array = take('[');
        section = key(']');
        skip_line();
        continue;
      }
      const std::string name = key('=');
      if (!take('=')) {
        skip_line();
        continue;
      }
      std::string found = value();
      if (!in_table_array && (section.empty() ? name : section + "." + name) == want) {
        return found;
      }
    }
    return std::nullopt;
  }

 private:
  bool more() const noexcept { return at_ < text_.size(); }
  char peek() const noexcept { return more() ? text_[at_] : '\0'; }
  bool take(char c) noexcept {
    if (!more() || text_[at_] != c) return false;
    ++at_;
    return true;
  }
  static bool blank(char c) noexcept { return c == ' ' || c == '\t' || c == '\r'; }
  void skip_blanks() noexcept {
    while (more() && blank(peek())) ++at_;
  }
  void skip_line() noexcept {
    while (more() && peek() != '\n') ++at_;
  }
  bool skip_to_item() noexcept {
    while (more()) {
      if (peek() == '#') {
        skip_line();
      } else if (blank(peek()) || peek() == '\n') {
        ++at_;
      } else {
        return true;
      }
    }
    return false;
  }

  /// A key such as `a."b c".d`, up to `stop` or the end of the line.
  std::string key(char stop) {
    std::string out;
    while (more() && peek() != stop && peek() != '\n') {
      if (peek() == '"' || peek() == '\'') {
        out += quoted();
      } else {
        if (!blank(peek())) out += peek();
        ++at_;
      }
    }
    return out;
  }

  std::string value() {
    skip_blanks();
    if (peek() == '"' || peek() == '\'') {
      std::string out = quoted();
      skip_line();
      return out;
    }
    const size_t from = at_;
    size_t to = at_;
    for (int depth = 0; more() && (depth > 0 || peek() != '\n');) {
      const char c = peek();
      if (c == '#') {
        skip_line();
      } else if (c == '"' || c == '\'') {
        (void)quoted();
        to = at_;
      } else {
        if (c == '[' || c == '{') ++depth;
        if (c == ']' || c == '}') --depth;
        ++at_;
        if (!blank(c) && c != '\n') to = at_;
      }
    }
    return std::string(text_.substr(from, to - from));
  }

  /// A string in any of TOML's four forms. The cursor is on its first quote.
  std::string quoted() {
    const char quote = peek();
    const std::string fence(3, quote);
    const bool block = text_.substr(at_, 3) == fence;
    at_ += block ? 3 : 1;
    if (block) {
      if (text_.substr(at_, 2) == "\r\n") ++at_;
      (void)take('\n');
    }
    std::string out;
    while (more()) {
      if (block && text_.substr(at_, 3) == fence) {
        // Up to two quotes may stand right before the closing three.
        while (text_.substr(at_ + 1, 3) == fence) {
          out += quote;
          ++at_;
        }
        at_ += 3;
        break;
      }
      if (!block && (take(quote) || peek() == '\n')) break;
      if (quote == '"' && take('\\')) {
        escape(out);
      } else {
        out += peek();
        ++at_;
      }
    }
    return out;
  }

  void escape(std::string& out) {
    const char c = peek();
    if (more()) ++at_;
    switch (c) {
      case 'b': out += '\b'; break;
      case 't': out += '\t'; break;
      case 'n': out += '\n'; break;
      case 'f': out += '\f'; break;
      case 'r': out += '\r'; break;
      case 'e': out += '\x1b'; break;
      case 'x': utf8(out, hex(2)); break;
      case 'u': utf8(out, hex(4)); break;
      case 'U': utf8(out, hex(8)); break;
      case ' ':
      case '\t':
      case '\r':
      case '\n':
        // A backslash at the end of a line joins it with the next text.
        while (more() && (blank(peek()) || peek() == '\n')) ++at_;
        break;
      default: out += c; break;
    }
  }

  uint32_t hex(int digits) noexcept {
    uint32_t code = 0;
    for (; digits > 0 && more(); --digits, ++at_) {
      const char c = peek();
      const int digit = c >= '0' && c <= '9'   ? c - '0'
                        : c >= 'a' && c <= 'f' ? c - 'a' + 10
                        : c >= 'A' && c <= 'F' ? c - 'A' + 10
                                               : -1;
      if (digit < 0) break;
      code = code * 16 + static_cast<uint32_t>(digit);
    }
    return code;
  }

  static void utf8(std::string& out, uint32_t code) {
    const auto tail = [&](int shift) {
      out += static_cast<char>(0x80 | ((code >> shift) & 0x3F));
    };
    if (code < 0x80) {
      out += static_cast<char>(code);
    } else if (code < 0x800) {
      out += static_cast<char>(0xC0 | (code >> 6));
      tail(0);
    } else if (code < 0x10000) {
      out += static_cast<char>(0xE0 | (code >> 12));
      tail(6);
      tail(0);
    } else {
      out += static_cast<char>(0xF0 | ((code >> 18) & 0x07));
      tail(12);
      tail(6);
      tail(0);
    }
  }

  std::string_view text_;
  size_t at_ = 0;
};

}  // namespace detail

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
  std::string_view kind = {};
  uint64_t actor_id = 0;
  std::string_view key = {};
  uint32_t priority = 1;  // 0 = low, 1 = normal, 2 = high
  std::string_view tag = {};
  std::string_view intent = {};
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
      detail::end_registration(api_, mod_id_, api_->unsubscribe_event, handle_);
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
      detail::end_registration(api_, mod_id_, api_->hook_remove, info_.handle);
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
      detail::end_registration(api_, mod_id_, api_->lease_release, token_);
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
      detail::end_registration(api_, mod_id_, api_->pipeline_remove, handle_);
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

  /// Sends a JSON payload to every subscriber of `topic`, Lua or native. Start your topics with
  /// your mod ID. Only the game and FableExt send `actor.*`, `config.changed`,
  /// `world.time_skipped` and `fablex.*` other than `fablex.quest.event`.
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
    handlers_.push_back(std::make_unique<EventSlot>(
        api_, mod_id_, "the handler for event '" + std::string(topic) + "'", std::move(handler)));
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
    auto slot = std::make_unique<FrameTaskSlot>(api_, mod_id_, "a task for the frame thread",
                                                std::move(task));
    const FablexStatus st = api_->run_on_frame_thread(api_->host_ctx, str(mod_id_),
                                                      &Host::on_frame_task, slot.get());
    if (st == FablexStatus_Ok) (void)slot.release();  // on_frame_task frees it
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
    return detail::TomlFinder(*text).find(key);
  }

  /// A whole number, also when it is written as `2.0`.
  long long config_int(std::string_view key, long long fallback) const {
    const auto v = config_value(key);
    if (!v || v->empty()) return fallback;
    char* end = nullptr;
    const long long n = std::strtoll(v->c_str(), &end, 10);
    if (*end == '\0') return n;
    const double d = std::strtod(v->c_str(), &end);
    // Doubles above 2^53 no longer hold every whole number.
    const bool whole = *end == '\0' && std::fabs(d) <= 9007199254740992.0 && std::floor(d) == d;
    return whole ? static_cast<long long>(d) : fallback;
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
    auto slot = std::make_unique<InterfaceSlot>(
        api_, mod_id_, "the handler of interface '" + std::string(name) + "'", std::move(handler));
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
    std::unique_ptr<LeaseSlot> slot;
    FablexLeaseReleasedFn cb = nullptr;
    void* ud = nullptr;
    if (on_release) {
      slot = std::make_unique<LeaseSlot>(
          api_, mod_id_, "on_release of the '" + std::string(spec.kind) + "' lease",
          std::move(on_release));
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
    auto slot = std::make_unique<PipelineSlot>(
        api_, mod_id_, "the handler for pipeline '" + std::string(seam) + "'", std::move(handler));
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

  /// Reads this mod's own world flag as JSON (`true`, `3` or `"text"`), which a script, a quest
  /// file or `actuate("SetWorldFlag", ...)` stored in the current save. `flag` is
  /// `<mod_id>:<name>`. Returns `std::nullopt` when it is not set or is not a flag of this mod.
  std::optional<std::string> world_flag(std::string_view flag) const {
    const size_t colon = flag.find(':');
    if (colon == std::string_view::npos || flag.substr(0, colon) != mod_id_) return std::nullopt;
    // A co-save key cannot hold '/', so the host stores it as 'S'.
    std::string key = "__world_flag." + std::string(flag.substr(colon + 1));
    for (char& c : key) {
      if (c == '/') c = 'S';
    }
    return cosave_get(key);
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
  /// `FABLEX_INPUT_HIDE_CURSOR` and `FABLEX_INPUT_HOLD_CURSOR`) from the game until the next
  /// call; `0` gives them back.
  FablexStatus capture_input(uint32_t devices) const {
    if (!FABLEX_HOST_HAS(api_, input_capture)) return FablexStatus_ErrNotFound;
    return api_->input_capture(api_->host_ctx, str(mod_id_), devices);
  }

  /// Gives the game its input back.
  FablexStatus release_input() const { return capture_input(0); }

 private:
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

  template <typename Handler>
  struct Slot : detail::CallbackSite {
    Slot(const FablexHostApi* api, std::string_view mod_id, std::string what, Handler fn)
        : CallbackSite(api, mod_id, std::move(what)), handler(std::move(fn)) {}
    Handler handler;
  };
  using EventSlot = Slot<EventHandler>;
  using FrameTaskSlot = Slot<std::function<void()>>;
  using LeaseSlot = Slot<LeaseReleaseHandler>;

  struct PipelineSlot : Slot<PipelineHandler> {
    using Slot::Slot;
    std::string last_veto;
  };

  struct InterfaceSlot : Slot<InterfaceHandler> {
    using Slot::Slot;
    std::string cached_key;
    std::string cached_result;
    bool has_cache = false;
  };

  static void on_event(void* user_data, FablexStr topic, FablexStr json) {
    auto* slot = static_cast<EventSlot*>(user_data);
    slot->run([&] { slot->handler(view(topic), view(json)); });
  }

  static void on_frame_task(void* user_data) {
    if (user_data == nullptr) return;
    const std::unique_ptr<FrameTaskSlot> slot(static_cast<FrameTaskSlot*>(user_data));
    slot->run([&] {
      if (slot->handler) slot->handler();
    });
  }

  static void on_lease_released(void* user_data, uint64_t token, FablexStr event_json) {
    if (user_data == nullptr) return;
    auto* slot = static_cast<LeaseSlot*>(user_data);
    slot->run([&] { slot->handler(token, view(event_json)); });
  }

  static FablexStatus on_interface_invoke(void* invoke_ctx, FablexStr method, FablexStr args_json,
                                          uint8_t* out_buf, size_t buf_cap, size_t* out_len) {
    if (invoke_ctx == nullptr || out_len == nullptr) return FablexStatus_ErrInvalidArg;
    auto* slot = static_cast<InterfaceSlot*>(invoke_ctx);
    const std::string_view m = view(method);
    const std::string_view a = view(args_json);
    FablexStatus status = FablexStatus_ErrInternal;
    const bool ok = slot->run([&] {
      std::string key;
      key.reserve(m.size() + 1 + a.size());
      key.append(m);
      key.push_back('\0');
      key.append(a);
      if (!slot->has_cache || slot->cached_key != key) {
        auto res = slot->handler(m, a);
        if (!res.has_value()) {
          slot->has_cache = false;
          status = FablexStatus_ErrNotFound;
          return;
        }
        slot->cached_key = std::move(key);
        slot->cached_result = std::move(*res);
        slot->has_cache = true;
      }
      *out_len = slot->cached_result.size();
      if (out_buf == nullptr || buf_cap < slot->cached_result.size()) {
        status = FablexStatus_ErrBufferTooSmall;
        return;
      }
      if (!slot->cached_result.empty()) {
        std::memcpy(out_buf, slot->cached_result.data(), slot->cached_result.size());
      }
      slot->has_cache = false;
      status = FablexStatus_Ok;
    });
    if (!ok) slot->has_cache = false;
    return status;
  }

  static void on_pipeline(void* user_data, FablexStr seam, double base_value, double final_value,
                          FablexStr context_json, FablexPipelineOutput* out) {
    if (user_data == nullptr || out == nullptr) return;
    *out = FablexPipelineOutput{};
    auto* slot = static_cast<PipelineSlot*>(user_data);
    const bool ok = slot->run([&] {
      PipelineEval eval(view(seam), base_value, final_value, view(context_json), out,
                        &slot->last_veto);
      slot->handler(eval);
    });
    if (!ok) *out = FablexPipelineOutput{};  // drop what it had contributed before it threw
  }

  const FablexHostApi* api_ = nullptr;
  std::string_view mod_id_;
  std::vector<std::unique_ptr<EventSlot>> handlers_;
  std::vector<std::unique_ptr<PipelineSlot>> pipeline_handlers_;
  std::vector<std::unique_ptr<InterfaceSlot>> interface_handlers_;
  std::vector<std::unique_ptr<LeaseSlot>> lease_handlers_;
};

/// Base class for a plugin. Override what you need; FABLEX_PLUGIN wires it up.
///
/// FableExt makes one object of your class. When it unloads the plugin, it calls on_unload and
/// then destroys the object, while the host still works, so guards can be members. When the
/// player closes the game, neither happens: subscribe to `fablex.game.closing` for that.
class Plugin {
 public:
  virtual ~Plugin() = default;
  /// Called once after loading. Keep `host`: it stays valid until on_unload returns.
  virtual void on_register(Host& /*host*/) {}
  virtual void on_world_pre_init() {}
  /// Once for each save the player loads. A plugin that is suspended at that moment gets this
  /// call when it runs again.
  virtual void on_world_ready() {}
  /// Every frame, with the frame time in seconds.
  virtual void on_tick(float /*dt_seconds*/) {}
  /// Before FableExt unloads the plugin. Not called when the player closes the game.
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
  /// The plugin object, from `entry` until `on_unload`. A pointer, so that nothing destroys the
  /// object when the process ends, when FableExt may be gone already.
  FABLEX_LOCAL static T*& instance() {
    static T* plugin = nullptr;
    return plugin;
  }

  static void destroy() noexcept {
    delete instance();
    instance() = nullptr;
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
      if (host().valid()) host().error(std::string("uncaught C++ exception: ") + what);
    } catch (...) {
    }
  }

  static FablexStatus on_register(void* ctx, const FablexHostApi* api) {
    auto* p = static_cast<T*>(ctx);
    const FablexStatus status = guard([&] {
      static_cast<Plugin*>(p)->host_ = Host(api, mod_id());
      p->on_register(static_cast<Plugin*>(p)->host_);
    });
    if (status != FablexStatus_Ok) destroy();  // FableExt drops the plugin without on_unload
    return status;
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
    const FablexStatus status = guard([&] { static_cast<T*>(ctx)->on_unload(); });
    destroy();
    return status;
  }

  FABLEX_LOCAL static std::string_view& mod_id() {
    static std::string_view id;
    return id;
  }

  /// For errors only: works before `on_register` too.
  FABLEX_LOCAL static Host& host() {
    static Host log_host;
    return log_host;
  }

  static FablexStatus entry(const FablexHostApi* host_api, FablexPluginVTable* out,
                            std::string_view id) noexcept {
    if (host_api == nullptr || out == nullptr) return FablexStatus_ErrInvalidArg;
    // Validate struct_size and ABI compatibility BEFORE making the plugin object, so its
    // constructor never executes against an incompatible host. While ABI major is 0, every
    // minor version is breaking and must match exactly; for major >= 1, host minor >= plugin minor.
    const bool minor_ok = (FABLEX_ABI_MAJOR == 0) ? (host_api->abi_minor == FABLEX_ABI_MINOR)
                                                  : (host_api->abi_minor >= FABLEX_ABI_MINOR);
    if (host_api->struct_size < offsetof(FablexHostApi, log) + sizeof(host_api->log) ||
        host_api->abi_major != FABLEX_ABI_MAJOR || !minor_ok) {
      return FablexStatus_ErrAbiMismatch;
    }
    mod_id() = id;
    host() = Host(host_api, id);
    if (instance() == nullptr) {
      const FablexStatus made = guard([] { instance() = new T(); });
      if (made != FablexStatus_Ok) return made;
    }
    *out = FablexPluginVTable{};
    out->struct_size = sizeof(FablexPluginVTable);
    out->abi_major = FABLEX_ABI_MAJOR;
    out->abi_minor = FABLEX_ABI_MINOR;
    out->plugin_ctx = instance();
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
