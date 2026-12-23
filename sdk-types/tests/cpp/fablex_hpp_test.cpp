// Tests for sdk-types/fablex.hpp against a fake host table. Built and run by
// scripts/onboarding/check_examples.py (CMake + CTest).

#include "fablex.hpp"

#include <cstdio>
#include <cstring>
#include <stdexcept>
#include <string>
#include <vector>

static int failures = 0;
#define CHECK(cond)                                                    \
  do {                                                                 \
    if (!(cond)) {                                                     \
      std::fprintf(stderr, "%s:%d: CHECK failed: %s\n", __FILE__, __LINE__, #cond); \
      ++failures;                                                      \
    }                                                                  \
  } while (0)

namespace {

std::vector<std::string> g_logs;
std::string g_config =
    "# settings\nevery = 3\nname = \"Hero\" # comment\nratio = 0.5\non = true\n\n"
    "[table]\nevery = 9\n\n[general]\nenabled = true\nscale = 2.25\nwhole = 2.0\n"
    "path = \"C:\\\\mods \\\"x\\\" # 1\"\nraw = 'C:\\mods'\n\"two words\" = 'yes'\n"
    "text = \"\"\"\none = 1\n\\u00e9 \\\n   end\"\"\"\nlist = [\n  1, # one\n  \"]\",\n]\nafter = 4\n";
std::string g_saved;
FablexEventCallbackFn g_cb = nullptr;
void* g_cb_data = nullptr;

FablexStatus fake_log(void*, FablexStr mod, FablexLogLevel level, FablexStr msg) {
  g_logs.push_back(std::string(fablex::view(mod)) + "|" + std::to_string(level) + "|" +
                   std::string(fablex::view(msg)));
  return FablexStatus_Ok;
}

FablexStatus fake_emit(void*, FablexStr, FablexStr topic, FablexStr json) {
  if (g_cb != nullptr) g_cb(g_cb_data, topic, json);
  return FablexStatus_Ok;
}

FablexStatus fake_subscribe(void*, FablexStr, FablexStr, FablexEventCallbackFn cb, void* data,
                            FablexCallbackHandle* out) {
  g_cb = cb;
  g_cb_data = data;
  *out = 1;
  return FablexStatus_Ok;
}

// Two-call buffer convention: too small first, then the data.
FablexStatus copy_out(const std::string& s, uint8_t* buf, size_t cap, size_t* len) {
  *len = s.size();
  if (cap < s.size()) return FablexStatus_ErrBufferTooSmall;
  std::memcpy(buf, s.data(), s.size());
  return FablexStatus_Ok;
}

FablexStatus fake_config(void*, FablexStr, uint8_t* buf, size_t cap, size_t* len) {
  return copy_out(g_config, buf, cap, len);
}

FablexStatus fake_cosave_get(void*, FablexStr, FablexStr key, uint8_t* buf, size_t cap,
                             size_t* len) {
  if (fablex::view(key) == "__world_flag.act1Sgate") return copy_out("true", buf, cap, len);
  if (g_saved.empty()) return FablexStatus_ErrNotFound;
  return copy_out(g_saved, buf, cap, len);
}

FablexStatus fake_cosave_set(void*, FablexStr, FablexStr, FablexBytes v) {
  g_saved.assign(reinterpret_cast<const char*>(v.ptr), v.len);
  return FablexStatus_Ok;
}

uint64_t g_last_pipe_handle = 0;
uint32_t g_last_pipe_phase = 99;
double g_last_pipe_value = 0.0;
FablexPipelineCallbackFn g_last_pipe_cb = nullptr;
void* g_last_pipe_ud = nullptr;
int g_probe_constructed = 0;
int g_probe_destroyed = 0;

FablexStatus fake_pipeline_register(void*, FablexStr, FablexStr, uint32_t phase, int32_t, uint32_t,
                                    FablexPipelineCallbackFn cb, void* ud, uint64_t* out_handle) {
  g_last_pipe_phase = phase;
  g_last_pipe_cb = cb;
  g_last_pipe_ud = ud;
  *out_handle = ++g_last_pipe_handle;
  return FablexStatus_Ok;
}

FablexStatus fake_pipeline_constant(void*, FablexStr, FablexStr, uint32_t phase, int32_t, uint32_t,
                                    double value, double, uint64_t* out_handle) {
  g_last_pipe_phase = phase;
  g_last_pipe_value = value;
  *out_handle = ++g_last_pipe_handle;
  return FablexStatus_Ok;
}

FablexStatus fake_pipeline_remove(void*, FablexStr, uint64_t handle) {
  return handle == g_last_pipe_handle ? FablexStatus_Ok : FablexStatus_ErrNotFound;
}

FablexStatus fake_actuate(void*, FablexStr mod, FablexStr name, FablexStr args, uint8_t* buf,
                          size_t cap, size_t* len) {
  std::string out = std::string("{\"status\":\"accepted\",\"mod\":\"") +
                    std::string(fablex::view(mod)) + "\",\"act\":\"" +
                    std::string(fablex::view(name)) + "\",\"args\":" +
                    std::string(fablex::view(args)) + "}";
  return copy_out(out, buf, cap, len);
}

int g_unsubscribed = 0;
FablexFrameTaskFn g_frame_task_fn = nullptr;
void* g_frame_task_ud = nullptr;
uint64_t g_hook_removed = 0;
uint64_t g_lease_released = 0;
std::string g_actor_saved;
float g_morph_val = 0.0f;
FablexInterfaceInvokeFn g_iface_fn = nullptr;
void* g_iface_ctx = nullptr;
const void* g_iface_vtable = nullptr;
int g_dummy_vtable = 77;
int g_dummy_orig = 88;

FablexStatus fake_unsubscribe(void*, FablexStr, FablexCallbackHandle h) {
  if (h == 1) {
    ++g_unsubscribed;
    g_cb = nullptr;
    return FablexStatus_Ok;
  }
  return FablexStatus_ErrNotFound;
}

FablexStatus fake_run_on_frame(void*, FablexStr, FablexFrameTaskFn fn, void* ud) {
  g_frame_task_fn = fn;
  g_frame_task_ud = ud;
  return FablexStatus_Ok;
}

FablexStatus fake_build_info(void*, uint8_t* buf, size_t cap, size_t* len) {
  return copy_out("{\"known_build\":true}", buf, cap, len);
}

const void* fake_query_domain(void*, uint32_t, uint32_t) { return nullptr; }

FablexStatus fake_resolve_field(void*, FablexStr, FablexStr, uint32_t* offset,
                                uint32_t* value_type) {
  *offset = 4;
  if (value_type != nullptr) *value_type = FABLEX_VALUE_F32;
  return FablexStatus_Ok;
}

FablexStatus fake_hook_install(void*, FablexStr, uint64_t, const void*, const void** out_orig,
                               uint64_t* out_handle) {
  *out_orig = &g_dummy_orig;
  *out_handle = 55;
  return FablexStatus_Ok;
}

FablexStatus fake_hook_remove(void*, FablexStr, uint64_t handle) {
  g_hook_removed = handle;
  return FablexStatus_Ok;
}

FablexStatus fake_provide_interface(void*, FablexStr, FablexStr, FablexStr,
                                    FablexInterfaceInvokeFn fn, void* ctx, const void* vt) {
  g_iface_fn = fn;
  g_iface_ctx = ctx;
  g_iface_vtable = vt;
  return FablexStatus_Ok;
}

const void* fake_query_interface(void*, FablexStr, FablexStr) { return g_iface_vtable; }

FablexStatus fake_call_interface(void*, FablexStr, FablexStr, FablexStr, FablexStr method,
                                 FablexStr args, uint8_t* buf, size_t cap, size_t* len) {
  if (g_iface_fn == nullptr) return FablexStatus_ErrNotFound;
  return g_iface_fn(g_iface_ctx, method, args, buf, cap, len);
}

FablexStatus fake_cosave_actor_get(void*, FablexStr, uint64_t, FablexStr, uint8_t* buf, size_t cap,
                                   size_t* len) {
  if (g_actor_saved.empty()) return FablexStatus_ErrNotFound;
  return copy_out(g_actor_saved, buf, cap, len);
}

FablexStatus fake_cosave_actor_set(void*, FablexStr, uint64_t, FablexStr, FablexBytes v) {
  g_actor_saved.assign(reinterpret_cast<const char*>(v.ptr), v.len);
  return FablexStatus_Ok;
}

FablexStatus fake_cosave_actor_delete(void*, FablexStr, uint64_t, FablexStr) {
  g_actor_saved.clear();
  return FablexStatus_Ok;
}

bool g_on_frame_thread = true;
FablexLeaseReleasedFn g_lease_cb = nullptr;
void* g_lease_ud = nullptr;

FablexStatus fake_lease_acquire(void*, FablexStr, FablexStr, uint64_t, FablexStr, uint32_t,
                                FablexStr, FablexStr, FablexLeaseReleasedFn cb, void* ud,
                                uint64_t* out_token) {
  g_lease_cb = cb;
  g_lease_ud = ud;
  *out_token = 91;
  return FablexStatus_Ok;
}

FablexStatus fake_lease_release(void*, FablexStr, uint64_t token) {
  if (!g_on_frame_thread) return FablexStatus_ErrConflict;
  g_lease_released = token;
  return FablexStatus_Ok;
}

FablexStatus fake_lease_check(void*, FablexStr, FablexStr, uint64_t, FablexStr, uint8_t* buf,
                              size_t cap, size_t* len) {
  return copy_out("{\"token\":91,\"holder\":\"probe-mod\"}", buf, cap, len);
}

FablexStatus fake_morph_set(void*, FablexStr, uint64_t, FablexStr, float value, float, uint32_t,
                            uint32_t* out_status) {
  g_morph_val = value;
  if (out_status != nullptr) *out_status = FABLEX_MORPH_APPLIED;
  return FablexStatus_Ok;
}

FablexStatus fake_morph_get(void*, FablexStr, uint64_t, FablexStr, float* out_val) {
  *out_val = g_morph_val;
  return FablexStatus_Ok;
}

FablexStatus fake_morph_clear(void*, FablexStr, uint64_t, FablexStr) {
  g_morph_val = 0.0f;
  return FablexStatus_Ok;
}

FablexStatus fake_content_get(void*, FablexStr id, uint8_t* buf, size_t cap, size_t* len) {
  return copy_out(std::string("{\"id\":\"") + std::string(fablex::view(id)) + "\"}", buf, cap,
                  len);
}

FablexStatus fake_content_list(void*, FablexStr, uint8_t* buf, size_t cap, size_t* len) {
  return copy_out("[\"probe:blade\"]", buf, cap, len);
}

FablexStatus fake_contract_ask(void*, FablexStr, FablexStr, FablexStr, FablexStr, uint8_t* buf,
                               size_t cap, size_t* len) {
  return copy_out("42.5", buf, cap, len);
}

FablexStatus fake_contract_list(void*, uint8_t* buf, size_t cap, size_t* len) {
  return copy_out("[{\"name\":\"contract.price\",\"gather\":\"sum\",\"providers\":[\"a\"]}]", buf,
                  cap, len);
}

uint32_t g_captured = 0;

FablexStatus fake_input_state(void*, FablexStr, FablexInputState* out) {
  if (out->struct_size < sizeof(FablexInputState)) return FablexStatus_ErrInvalidArg;
  out->keys_down['W' / 64] = uint64_t{1} << ('W' % 64);
  out->buttons_down = 1u << FABLEX_MOUSE_RIGHT;
  out->mouse_x = 12.0f;
  out->captured = g_captured;
  return FablexStatus_Ok;
}

FablexStatus fake_input_events(void*, FablexStr, FablexInputEvent* out, size_t cap,
                               size_t* count) {
  *count = 2;
  if (cap < 2) return FablexStatus_ErrBufferTooSmall;
  out[0] = FablexInputEvent{FABLEX_INPUT_EVENT_KEY_DOWN, 'W', 0, 0.0f, 0.0f};
  out[1] = FablexInputEvent{FABLEX_INPUT_EVENT_BUTTON_UP, FABLEX_MOUSE_LEFT, 0, 1.0f, 2.0f};
  return FablexStatus_Ok;
}

FablexStatus fake_input_capture(void*, FablexStr, uint32_t devices) {
  g_captured = devices;
  return FablexStatus_Ok;
}

FablexHostApi full_host() {
  FablexHostApi h{};
  h.struct_size = sizeof(FablexHostApi);
  h.abi_major = FABLEX_ABI_MAJOR;
  h.abi_minor = FABLEX_ABI_MINOR;
  h.log = fake_log;
  h.emit_event = fake_emit;
  h.subscribe_event = fake_subscribe;
  h.get_config_toml = fake_config;
  h.cosave_get = fake_cosave_get;
  h.cosave_set = fake_cosave_set;
  h.query_domain = fake_query_domain;
  h.get_build_info = fake_build_info;
  h.hook_install = fake_hook_install;
  h.hook_remove = fake_hook_remove;
  h.provide_interface = fake_provide_interface;
  h.query_interface = fake_query_interface;
  h.call_interface = fake_call_interface;
  h.cosave_actor_get = fake_cosave_actor_get;
  h.cosave_actor_set = fake_cosave_actor_set;
  h.cosave_actor_delete = fake_cosave_actor_delete;
  h.resolve_field = fake_resolve_field;
  h.lease_acquire = fake_lease_acquire;
  h.lease_release = fake_lease_release;
  h.lease_check = fake_lease_check;
  h.morph_set = fake_morph_set;
  h.morph_get = fake_morph_get;
  h.morph_value = fake_morph_get;
  h.morph_clear = fake_morph_clear;
  h.pipeline_register = fake_pipeline_register;
  h.pipeline_remove = fake_pipeline_remove;
  h.pipeline_constant = fake_pipeline_constant;
  h.actuate = fake_actuate;
  h.run_on_frame_thread = fake_run_on_frame;
  h.unsubscribe_event = fake_unsubscribe;
  h.content_get = fake_content_get;
  h.content_list = fake_content_list;
  h.contract_ask = fake_contract_ask;
  h.contract_list = fake_contract_list;
  h.input_state = fake_input_state;
  h.input_events = fake_input_events;
  h.input_capture = fake_input_capture;
  return h;
}

struct Probe : fablex::Plugin {
  Probe() { ++g_probe_constructed; }
  ~Probe() override { ++g_probe_destroyed; }
  std::optional<fablex::LeaseGuard> lease;  // a guard as a member, as a mod would keep it
  int registered = 0;
  int ticks = 0;
  void on_register(fablex::Host& host) override {
    ++registered;
    host.info("hi");
    lease = host.lease_acquire(fablex::LeaseSpec{"camera"});
  }
  void on_tick(float) override {
    if (++ticks == 2) throw 42;  // must not escape into FableExt
  }
};

struct NoStart : fablex::Plugin {
  NoStart() { throw std::runtime_error("no start"); }
};

bool logged(const std::string& line) {
  for (const auto& l : g_logs) {
    if (l == line) return true;
  }
  return false;
}

}  // namespace

FABLEX_PLUGIN(Probe, "probe-mod")

int main() {
  // Entry: ABI checks must reject incompatible 0.x minor BEFORE constructing static Probe!
  FablexHostApi host = full_host();
  FablexPluginVTable vt2{};
  CHECK(fablex_plugin_entry(nullptr, &vt2) == FablexStatus_ErrInvalidArg);
  FablexHostApi wrong_minor = host;
  wrong_minor.abi_minor = FABLEX_ABI_MINOR + 1;
  CHECK(fablex_plugin_entry(&wrong_minor, &vt2) == FablexStatus_ErrAbiMismatch);
  CHECK(g_probe_constructed == 0);
  FablexHostApi wrong = host;
  wrong.abi_major = FABLEX_ABI_MAJOR + 1;
  CHECK(fablex_plugin_entry(&wrong, &vt2) == FablexStatus_ErrAbiMismatch);
  CHECK(g_probe_constructed == 0);

  FablexPluginVTable vt{};
  CHECK(fablex_plugin_entry(&host, &vt) == FablexStatus_Ok);
  CHECK(g_probe_constructed == 1);
  CHECK(vt.struct_size == sizeof(FablexPluginVTable));
  CHECK(fablex::view(vt.mod_id) == "probe-mod");

  // Callbacks reach the class; exceptions become ErrInternal.
  CHECK(vt.on_register(vt.plugin_ctx, &host) == FablexStatus_Ok);
  CHECK(g_logs.size() == 1 && g_logs[0] == "probe-mod|2|hi");
  CHECK(vt.on_tick(vt.plugin_ctx, 0.016f) == FablexStatus_Ok);
  CHECK(vt.on_tick(vt.plugin_ctx, 0.016f) == FablexStatus_ErrInternal);
  // Unloading destroys the plugin object while the host still works, so its guards can end.
  CHECK(g_lease_released == 0 && g_probe_destroyed == 0);
  CHECK(vt.on_unload(vt.plugin_ctx) == FablexStatus_Ok);
  CHECK(g_lease_released == 91 && g_probe_destroyed == 1);
  g_lease_released = 0;

  // A constructor that throws stops this plugin only.
  FablexPluginVTable vt3{};
  CHECK(fablex::Entry<NoStart>::entry(&host, &vt3, "no-start") == FablexStatus_ErrInternal);
  CHECK(logged("no-start|4|uncaught C++ exception: no start"));

  // Host wrapper.
  fablex::Host h(&host, "probe-mod");
  CHECK(h.config_int("every", 1) == 3);  // the top-level key, not [table].every
  CHECK(h.config_int("table.every", 0) == 9);
  CHECK(h.config_bool("general.enabled", false));
  CHECK(h.config_float("general.scale", 0.0) == 2.25);
  CHECK(!h.config_value("general.missing").has_value());
  CHECK(h.config_value("name") == std::optional<std::string>{"Hero"});
  CHECK(h.config_float("ratio", 0.0) == 0.5);
  CHECK(h.config_bool("on", false));
  CHECK(h.config_int("missing", 7) == 7);
  CHECK(h.config_int("name", 5) == 5);  // not a number: fallback
  CHECK(h.config_int("general.whole", 0) == 2);
  CHECK(h.config_int("general.scale", 7) == 7);  // 2.25 is not a whole number
  CHECK(h.config_value("general.path") == std::optional<std::string>{"C:\\mods \"x\" # 1"});
  CHECK(h.config_value("general.raw") == std::optional<std::string>{"C:\\mods"});
  CHECK(h.config_value("general.two words") == std::optional<std::string>{"yes"});
  CHECK(h.config_value("general.text") == std::optional<std::string>{"one = 1\n\xC3\xA9 end"});
  CHECK(!h.config_value("general.one").has_value());  // text inside a string is not a key
  CHECK(h.config_int("general.after", 0) == 4);

  CHECK(!h.cosave_get("k").has_value());
  std::string big(1000, 'x');  // bigger than the first 256-byte buffer
  CHECK(h.cosave_set("k", big) == FablexStatus_Ok);
  CHECK(h.cosave_get("k") == std::optional<std::string>{big});

  // World flags of this mod.
  CHECK(h.world_flag("probe-mod:act1/gate") == std::optional<std::string>{"true"});
  CHECK(!h.world_flag("other-mod:act1/gate").has_value());
  CHECK(!h.world_flag("act1/gate").has_value());

  // Per-actor co-save.
  CHECK(h.cosave_actor_set(77, "mood", "calm") == FablexStatus_Ok);
  CHECK(h.cosave_actor_get(77, "mood") == std::optional<std::string>{"calm"});
  CHECK(h.cosave_actor_delete(77, "mood") == FablexStatus_Ok);
  CHECK(!h.cosave_actor_get(77, "mood").has_value());

  // Scoped event subscription + RAII unsubscribe + run_on_frame_thread.
  std::string got;
  {
    auto sub = h.subscribe_scoped("t", [&](std::string_view topic, std::string_view json) {
      got = std::string(topic) + "=" + std::string(json);
    });
    CHECK(sub.has_value() && sub->handle() == 1);
    CHECK(h.emit("t", "{\"a\":1}") == FablexStatus_Ok);
    CHECK(got == "t={\"a\":1}");
  }
  CHECK(g_unsubscribed == 1);

  int task_ran = 0;
  CHECK(h.run_on_frame_thread([&] { task_ran = 7; }) == FablexStatus_Ok);
  CHECK(g_frame_task_fn != nullptr);
  g_frame_task_fn(g_frame_task_ud);
  CHECK(task_ran == 7);

  // Build info, query_domain, typed FieldOffset read/write, and RAII HookGuard.
  CHECK(h.build_info_json() == std::optional<std::string>{"{\"known_build\":true}"});
  CHECK(h.query_domain(1, 1) == nullptr);
  auto fo = h.resolve_field_offset("character.health");
  CHECK(fo.has_value() && fo->offset == 4 && fo->value_type == FABLEX_VALUE_F32);
  struct FakeObj {
    int32_t pad = 0;
    float hp = 10.0f;
  } obj;
  fo->write<float>(&obj, 99.5f);
  CHECK(fo->read<float>(&obj) == 99.5f);
  {
    auto hg = h.hook_install_scoped(0x1234, nullptr);
    CHECK(hg.has_value() && hg->original() == &g_dummy_orig && hg->handle() == 55);
  }
  CHECK(g_hook_removed == 55);

  // Interop provide/query/call (including >256 byte two-call cache).
  int invoke_calls = 0;
  CHECK(h.provide_interface(
            "api", "1.0.0",
            [&](std::string_view method, std::string_view) -> std::optional<std::string> {
              ++invoke_calls;
              if (method == "big") return std::string(400, 'z');
              return std::nullopt;
            },
            &g_dummy_vtable) == FablexStatus_Ok);
  CHECK(h.query_interface<int>("probe-mod/api") == &g_dummy_vtable);
  auto call_res = h.call_interface("probe-mod/api", "", "big", "{}");
  CHECK(call_res.has_value() && call_res->size() == 400 && invoke_calls == 1);

  // RAII LeaseGuard and lease_check.
  {
    fablex::LeaseSpec spec{};
    spec.kind = "actor_control";
    spec.actor_id = 77;
    spec.tag = "test";
    auto lg = h.lease_acquire(spec);
    CHECK(lg.has_value() && lg->token() == 91);
    auto chk = h.lease_check("actor_control", 77);
    CHECK(chk.has_value() && chk->find("probe-mod") != std::string::npos);
  }
  CHECK(g_lease_released == 91);

  // Ending a guard on another thread waits for the frame thread.
  g_lease_released = 0;
  g_frame_task_fn = nullptr;
  {
    auto lg = h.lease_acquire(fablex::LeaseSpec{"camera"});
    g_on_frame_thread = false;
  }
  g_on_frame_thread = true;
  CHECK(g_lease_released == 0 && g_frame_task_fn != nullptr);
  g_frame_task_fn(g_frame_task_ud);
  CHECK(g_lease_released == 91);

  // What a callback throws is in the log, and not once for each frame.
  CHECK(h.subscribe("boom", [](std::string_view, std::string_view) {
    throw std::runtime_error("event bug");
  }) == FablexStatus_Ok);
  g_logs.clear();
  for (int i = 0; i < 9; ++i) g_cb(g_cb_data, fablex::str("boom"), fablex::str("null"));
  CHECK(g_logs.size() == 5);
  CHECK(logged("probe-mod|4|the handler for event 'boom' threw an exception: event bug"));
  CHECK(logged("probe-mod|4|the handler for event 'boom' threw an exception: event bug "
               "(8 times so far)"));
  CHECK(h.run_on_frame_thread([] { throw 7; }) == FablexStatus_Ok);
  g_frame_task_fn(g_frame_task_ud);
  CHECK(logged("probe-mod|4|a task for the frame thread threw an exception: "
               "not a std::exception"));
  auto lt = h.lease_acquire(fablex::LeaseSpec{"camera"}, [](uint64_t, std::string_view) {
    throw std::runtime_error("lease bug");
  });
  g_lease_cb(g_lease_ud, 91, fablex::str("{}"));
  CHECK(logged("probe-mod|4|on_release of the 'camera' lease threw an exception: lease bug"));
  CHECK(h.provide_interface("bad", "1.0.0",
                            [](std::string_view, std::string_view) -> std::optional<std::string> {
                              throw std::runtime_error("interface bug");
                            }) == FablexStatus_Ok);
  CHECK(!h.call_interface("probe-mod/bad", "", "m").has_value());
  CHECK(logged("probe-mod|4|the handler of interface 'bad' threw an exception: interface bug"));

  // Morphs.
  uint32_t mst = 0;
  CHECK(h.morph_set(77, "probe:tall", 0.75f, 0.0f, 0, &mst) == FablexStatus_Ok);
  CHECK(mst == FABLEX_MORPH_APPLIED);
  CHECK(h.morph_get(77, "probe:tall") == std::optional<float>{0.75f});
  CHECK(h.morph_value(77, "probe:tall") == std::optional<float>{0.75f});
  CHECK(h.morph_clear(77, "probe:tall") == FablexStatus_Ok);

  // Value pipeline wrappers (ABI 0.3) including RAII PipelineGuard.
  {
    auto pg = h.pipeline_constant_scoped("economy.price", FABLEX_PIPELINE_PHASE_ADDITIVE, 12.5);
    CHECK(pg.has_value() && pg->handle() == 1);
    CHECK(g_last_pipe_phase == FABLEX_PIPELINE_PHASE_ADDITIVE && g_last_pipe_value == 12.5);
  }
  auto rh = h.pipeline_register(
      "economy.price", FABLEX_PIPELINE_PHASE_MULTIPLICATIVE,
      [](void*, FablexStr, double, double, FablexStr, FablexPipelineOutput* out) {
        out->contributed = true;
        out->value = 1.5;
      });
  CHECK(rh.has_value() && *rh == 2);
  CHECK(h.pipeline_remove(*rh) == FablexStatus_Ok);

  // Exception-safe std::function pipeline overload + owned veto_reason lifetime.
  bool throw_now = false;
  auto safe_h = h.pipeline_register(
      "test.veto_seam", FABLEX_PIPELINE_PHASE_VALIDATE,
      [&](fablex::Host::PipelineEval& eval) {
        if (throw_now) {
          eval.contribute(99.0);
          throw 123;
        }
        // Temporary std::string: owned inside Host::PipelineSlot so veto_reason never dangles!
        eval.veto(std::string("shop closed for ") + std::string(eval.seam));
      });
  CHECK(safe_h.has_value() && *safe_h == 3);
  CHECK(g_last_pipe_cb != nullptr);
  FablexPipelineOutput pout{};
  g_last_pipe_cb(g_last_pipe_ud, fablex::str("test.veto_seam"), 10.0, 10.0, fablex::str("{}"),
                 &pout);
  CHECK(pout.veto);
  CHECK(fablex::view(pout.veto_reason) == "shop closed for test.veto_seam");
  throw_now = true;
  g_last_pipe_cb(g_last_pipe_ud, fablex::str("test.veto_seam"), 10.0, 10.0, fablex::str("{}"),
                 &pout);
  CHECK(!pout.contributed && !pout.veto);
  CHECK(h.pipeline_remove(*safe_h) == FablexStatus_Ok);

  // Actuate, content, and shared contracts wrappers.
  auto act_res = h.actuate("AdjustGold", "{\"amount\":50}");
  CHECK(act_res.has_value());
  CHECK(act_res->find("\"act\":\"AdjustGold\"") != std::string::npos);
  CHECK(h.content_get("probe:blade") == std::optional<std::string>{"{\"id\":\"probe:blade\"}"});
  CHECK(h.content_list() == std::optional<std::string>{"[\"probe:blade\"]"});
  CHECK(h.contract_ask("contract.price", "{}") == std::optional<std::string>{"42.5"});
  auto clist = h.contract_list();
  CHECK(clist.has_value() && clist->find("contract.price") != std::string::npos);

  // Keyboard and mouse.
  CHECK(h.capture_input(FABLEX_INPUT_MOUSE) == FablexStatus_Ok);
  auto in = h.input();
  CHECK(in.has_value() && in->events.size() == 2);
  CHECK(in->key_down('W') && in->key_pressed('W') && !in->key_released('W'));
  CHECK(!in->key_down('A') && !in->key_down(100000));
  CHECK(in->button_down(FABLEX_MOUSE_RIGHT) && in->button_released(FABLEX_MOUSE_LEFT));
  CHECK(!in->button_pressed(FABLEX_MOUSE_LEFT));
  CHECK(in->state.mouse_x == 12.0f && in->state.captured == FABLEX_INPUT_MOUSE);
  CHECK(h.release_input() == FablexStatus_Ok && g_captured == 0);

  // An older, shorter host table: functions past its end report "not found" and are
  // never read.
  FablexHostApi old = full_host();
  old.struct_size = static_cast<uint32_t>(offsetof(FablexHostApi, emit_event));
  fablex::Host o(&old, "probe-mod");
  CHECK(o.log(FablexLogLevel_Info, "still works") == FablexStatus_Ok);
  CHECK(o.emit("t") == FablexStatus_ErrNotFound);
  CHECK(!o.config_toml().has_value());
  CHECK(!o.has_capability("actors.events"));
  CHECK(!o.resolve_id("character.apply_damage").has_value());
  CHECK(o.run_on_frame_thread([] {}) == FablexStatus_ErrNotFound);
  CHECK(!o.content_get("probe:blade").has_value());
  CHECK(!o.contract_list().has_value());
  CHECK(!o.input().has_value());
  CHECK(o.capture_input(0) == FablexStatus_ErrNotFound);

  // A default Host does nothing.
  fablex::Host none;
  CHECK(none.log(FablexLogLevel_Info, "x") == FablexStatus_ErrNotFound);

  if (failures == 0) std::printf("fablex.hpp: all checks passed\n");
  return failures == 0 ? 0 : 1;
}
