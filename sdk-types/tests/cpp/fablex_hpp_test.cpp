// Tests for sdk-types/fablex.hpp against a fake host table. Built and run by
// scripts/onboarding/check_examples.py (CMake + CTest).

#include "fablex.hpp"

#include <cstdio>
#include <cstring>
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
    "[table]\nevery = 9\n\n[general]\nenabled = true\nscale = 2.25\n";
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

FablexStatus fake_cosave_get(void*, FablexStr, FablexStr, uint8_t* buf, size_t cap, size_t* len) {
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
  h.pipeline_register = fake_pipeline_register;
  h.pipeline_remove = fake_pipeline_remove;
  h.pipeline_constant = fake_pipeline_constant;
  h.actuate = fake_actuate;
  return h;
}

struct Probe : fablex::Plugin {
  Probe() { ++g_probe_constructed; }
  int registered = 0;
  int ticks = 0;
  void on_register(fablex::Host& host) override {
    ++registered;
    host.info("hi");
  }
  void on_tick(float) override {
    if (++ticks == 2) throw 42;  // must not escape into FableExt
  }
};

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
  CHECK(vt.on_unload(vt.plugin_ctx) == FablexStatus_Ok);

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

  CHECK(!h.cosave_get("k").has_value());
  std::string big(1000, 'x');  // bigger than the first 256-byte buffer
  CHECK(h.cosave_set("k", big) == FablexStatus_Ok);
  CHECK(h.cosave_get("k") == std::optional<std::string>{big});

  std::string got;
  CHECK(h.subscribe("t", [&](std::string_view topic, std::string_view json) {
    got = std::string(topic) + "=" + std::string(json);
  }) == FablexStatus_Ok);
  CHECK(h.emit("t", "{\"a\":1}") == FablexStatus_Ok);
  CHECK(got == "t={\"a\":1}");

  // Value pipeline wrappers (ABI 0.3).
  auto ph = h.pipeline_constant("economy.price", FABLEX_PIPELINE_PHASE_ADDITIVE, 12.5);
  CHECK(ph.has_value() && *ph == 1);
  CHECK(g_last_pipe_phase == FABLEX_PIPELINE_PHASE_ADDITIVE && g_last_pipe_value == 12.5);
  CHECK(h.pipeline_remove(*ph) == FablexStatus_Ok);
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

  // Actuate wrapper (ABI 0.3).
  auto act_res = h.actuate("AdjustGold", "{\"amount\":50}");
  CHECK(act_res.has_value());
  CHECK(act_res->find("\"act\":\"AdjustGold\"") != std::string::npos);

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

  // A default Host does nothing.
  fablex::Host none;
  CHECK(none.log(FablexLogLevel_Info, "x") == FablexStatus_ErrNotFound);

  if (failures == 0) std::printf("fablex.hpp: all checks passed\n");
  return failures == 0 ? 0 : 1;
}
