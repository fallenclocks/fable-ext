// Milestone Herald: the finished mod from the "Your first C++ mod" tutorial.
//
// Build and run it in the mock game (a quick check; then try it in Fable with `fablex dev`):
//   cmake -S examples/first-cpp-mod -B examples/first-cpp-mod/build
//   cmake --build examples/first-cpp-mod/build
//   fablex run examples/first-cpp-mod

#include "fablex.hpp"

#include <string>

// All plugin state lives in the class. FableExt makes one instance and calls it.
class Herald : public fablex::Plugin {
 public:
  void on_register(fablex::Host& host) override {
    // config.defaults.toml, overridden by the player's _config/first-cpp-mod.toml.
    every_ = static_cast<int>(host.config_int("announce_every_seconds", 1));
    if (every_ < 1) every_ = 1;
    host.info("Milestone Herald ready (announcing every " + std::to_string(every_) +
              " second(s))");
  }

  void on_world_ready() override { host().info("The world is ready; counting play time"); }

  void on_tick(float dt_seconds) override {
    frames_ += 1;
    seconds_ += dt_seconds;
    const int whole = static_cast<int>(seconds_);
    if (whole >= announced_ + every_) {
      announced_ = whole;
      host().info("Second " + std::to_string(whole) + " of play (" + std::to_string(frames_) +
                  " frames)");
      // Sends a JSON payload to every subscriber of the topic, Lua or native.
      host().emit("first-cpp-mod.second", "{\"second\":" + std::to_string(whole) + "}");
    }
  }

  void on_unload() override { host().info("Goodbye"); }

 private:
  unsigned frames_ = 0;
  float seconds_ = 0.0f;
  int announced_ = 0;
  int every_ = 1;
};

FABLEX_PLUGIN(Herald, "first-cpp-mod")
