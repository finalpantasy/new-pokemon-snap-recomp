// SPDX-License-Identifier: MIT
// Dev bridge (docs/dev-bridge.md): control-channel verbs that drive a running game for quick A/B checks. Only reached through the SNAP_DEV=1
// control channel (nvn_dev.cpp ctl_poll -> dev_bridge_begin / dev_bridge_step, present thread); with SNAP_DEV unset nothing here runs.
//   state save|load <name>     in-RAM save state (runtime/os/os_state.cpp), answers when the worker finished
//   shot <path.png>            clean shot of the finished 3D scene at render size (nvn_freecam.cpp), answers when the PNG is written
//   opt <key> [<value>]        F1 option by settings key, through the same setter the menu uses (ui_options.cpp options_test_set)
//   freecam on|off             free camera (only during a ride); freecam pose [set <right> <up> <fwd> <yaw> <pitch>]
//   freeze on|off              stop / restart the game clock (free camera must be on)
//   wait <presents>            answers after that many presents
//   info                       pack, rail progress, free camera, save state, fps over 0.5 s, GPU busy ms
#include "nvn_dev.h"

#include <windows.h>

#include <chrono>
#include <cstdarg>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <mutex>
#include <string>

#include "hle/freecam.h"

namespace nvn { extern int g_presentCount; }
namespace snap::ui {
bool options_test_set(const std::string& key, const std::string& value);
std::string options_test_get(const std::string& key);
bool options_test_option_when(const std::string& key, std::string* when);
}  // namespace snap::ui

extern "C" {
struct SnapStateInfo {   // same layout as runtime/os/os_state.cpp
  int busy, has_state, last_op, last_ok, saves, loads, done;
  unsigned long long last_done_ms, saved_ms;
  char last_msg[112];
};
void snap_state_request(int op, const char* name);
void snap_state_info(SnapStateInfo* out);
int nvnHostDevShot(const char* path);
int nvnHostDevShotDone(char* msg, int cap);
int snap_freecam_pose_get(float rel[5], float eye[3], int* frozen);
int snap_route_rail_raw(float* prog, int* ago);
}
extern void (*g_snap_presence_open)(const char* path);   // runtime/hle/fs.cpp: every opened file

namespace {
double now_s() { return std::chrono::duration<double>(std::chrono::steady_clock::now().time_since_epoch()).count(); }

// last course pack opened (nx/Pack/LevelComposite/master/LC_<id>_<leg>_<x>.drp), chained in front of the presence hook
std::mutex g_pkMu;
std::string g_pack;
void (*g_prevOpen)(const char*) = nullptr;
void note_open(const char* path) {
  if (const char* lc = std::strstr(path, "LC_"); lc && (std::strstr(path, "LevelComposite/master/") || std::strstr(path, "LevelComposite\\master\\"))) {
    std::string s(lc);
    if (const size_t dot = s.find('.'); dot != std::string::npos) s.resize(dot);
    std::lock_guard<std::mutex> lk(g_pkMu);
    g_pack = s;
  }
  if (g_prevOpen) g_prevOpen(path);
}

enum Op { kNone, kState, kShot, kFcOn, kFcPose, kFreeze, kWait, kInfo };
struct Pending {
  Op op = kNone;
  int base = 0;          // state: done count before; shot: dev shots done before; wait: target present
  int want = 0;          // freecam on/off, freeze value
  int present0 = 0;
  double t0 = 0;
  std::string name;
} g_p;

std::string fmt(const char* f, ...) {
  char b[1024];
  va_list a; va_start(a, f); vsnprintf(b, sizeof b, f, a); va_end(a);
  return b;
}

std::string pose_line() {
  float rel[5], eye[3]; int frozen = 0;
  if (!snap_freecam_pose_get(rel, eye, &frozen)) return "err freecam is off\n";
  return fmt("ok pose %.3f %.3f %.3f %.2f %.2f eye %.3f %.3f %.3f frozen %d\n", rel[0], rel[1], rel[2], rel[3], rel[4], eye[0], eye[1], eye[2], frozen);
}

std::string info_text(double fps) {
  std::string pack;
  { std::lock_guard<std::mutex> lk(g_pkMu); pack = g_pack.empty() ? "none" : g_pack; }
  float prog = -1; int ago = 0;
  const int rail = snap_route_rail_raw(&prog, &ago);
  float rel[5], eye[3]; int frozen = 0;
  const int fc = snap_freecam_pose_get(rel, eye, &frozen);
  SnapStateInfo si{}; snap_state_info(&si);
  const double gpu = dev_gpu_busy();
  std::string o = "ok info\n";
  o += fmt("pack %s\n", pack.c_str());
  o += rail ? fmt("rail %.3f last_advance %d presents ago ride %d\n", prog, ago, hle::freecam::ride_active() ? 1 : 0) : std::string("rail none\n");
  o += fmt("freecam %s frozen %d\n", fc ? "on" : "off", frozen);
  o += fmt("state has %d busy %d saves %d loads %d last %s\n", si.has_state, si.busy, si.saves, si.loads, si.last_msg[0] ? si.last_msg : "-");
  o += fmt("fps %.1f present %d\n", fps, nvn::g_presentCount);
  o += gpu >= 0 ? fmt("gpu_busy_ms %.3f\n", gpu) : std::string("gpu_busy_ms off (send `timing on`)\n");
  return o;
}

bool on_off(const char* s, int* v) {
  if (!_stricmp(s, "on") || !strcmp(s, "1")) { *v = 1; return true; }
  if (!_stricmp(s, "off") || !strcmp(s, "0")) { *v = 0; return true; }
  return false;
}
}  // namespace

void dev_bridge_init() {
  static bool done = false;
  if (done) return;
  done = true;
  g_prevOpen = g_snap_presence_open;
  g_snap_presence_open = &note_open;
}

int dev_bridge_begin(const char* line, std::string* out) {
  char verb[32] = {}, a[512] = {}, b[512] = {};
  const int n = sscanf(line, "%31s %511s %511s", verb, a, b);
  if (n < 1) return 0;
  g_p = Pending{};
  g_p.present0 = nvn::g_presentCount; g_p.t0 = now_s();
  if (!_stricmp(verb, "state")) {
    const bool save = !_stricmp(a, "save"), load = !_stricmp(a, "load");
    if (n < 2 || (!save && !load)) { *out = "err state save|load <name>\n"; return 1; }
    SnapStateInfo si{}; snap_state_info(&si);
    g_p.op = kState; g_p.base = si.done; g_p.name = n >= 3 ? b : "dev";
    snap_state_request(save ? 1 : 2, g_p.name.c_str());
    return 2;
  }
  if (!_stricmp(verb, "shot")) {
    // the rest of the line is the path (it may hold spaces)
    const char* p = line + strlen(verb);
    while (*p == ' ' || *p == '\t') ++p;
    if (!*p) { *out = "err shot <path.png>\n"; return 1; }
    g_p.op = kShot; g_p.name = p; g_p.base = nvnHostDevShot(p);
    return 2;
  }
  if (!_stricmp(verb, "opt")) {
    if (n < 2) { *out = "err opt <settings_key> [<value>]\n"; return 1; }
    std::string when;
    if (!snap::ui::options_test_option_when(a, &when)) { *out = fmt("err unknown option %s\n", a); return 1; }
    if (n >= 3 && !snap::ui::options_test_set(a, b)) { *out = fmt("err option %s cannot be set (%s)\n", a, when.c_str()); return 1; }
    *out = fmt("ok %s %s %s\n", a, snap::ui::options_test_get(a).c_str(), when == "live" ? "live" : (when + " (needs a restart; not applied now)").c_str());
    return 1;
  }
  if (!_stricmp(verb, "freecam")) {
    int v;
    if (n >= 2 && on_off(a, &v)) {
      if (v && !hle::freecam::ride_active()) { *out = "err no ride: the free camera only works while a rail is running\n"; return 1; }
      hle::freecam::dev_request(v, -1, nullptr);
      g_p.op = kFcOn; g_p.want = v;
      return 2;
    }
    if (n >= 2 && !_stricmp(a, "pose")) {
      if (n < 3 || !_stricmp(b, "get")) { *out = pose_line(); return 1; }
      if (_stricmp(b, "set")) { *out = "err freecam pose [get | set <right> <up> <fwd> <yaw> <pitch>]\n"; return 1; }
      float f[5];
      const char* s = std::strstr(line, b) + 3;
      if (sscanf(s, "%f %f %f %f %f", &f[0], &f[1], &f[2], &f[3], &f[4]) != 5) { *out = "err freecam pose set needs 5 numbers\n"; return 1; }
      if (!hle::freecam::active()) { *out = "err freecam is off\n"; return 1; }
      hle::freecam::dev_request(-1, -1, f);
      g_p.op = kFcPose;
      return 2;
    }
    *out = "err freecam on|off|pose\n";
    return 1;
  }
  if (!_stricmp(verb, "freeze")) {
    int v;
    if (n < 2 || !on_off(a, &v)) { *out = "err freeze on|off\n"; return 1; }
    if (!hle::freecam::active()) { *out = "err freeze needs the free camera on (freecam on)\n"; return 1; }
    hle::freecam::dev_request(-1, v, nullptr);
    g_p.op = kFreeze; g_p.want = v;
    return 2;
  }
  if (!_stricmp(verb, "wait")) {
    const int k = n >= 2 ? atoi(a) : 1;
    if (k < 0 || k > 100000) { *out = "err wait <presents> (0..100000)\n"; return 1; }
    g_p.op = kWait; g_p.base = nvn::g_presentCount + k;
    return 2;
  }
  if (!_stricmp(verb, "info")) { g_p.op = kInfo; return 2; }
  return 0;
}

bool dev_bridge_step(std::string* out) {
  const int dp = nvn::g_presentCount - g_p.present0;
  const double ms = (now_s() - g_p.t0) * 1000.0;
  switch (g_p.op) {
    case kState: {
      SnapStateInfo si{}; snap_state_info(&si);
      if (si.done <= g_p.base) return false;
      *out = fmt("%s state %s '%s' %.0f ms: %s\n", si.last_ok ? "ok" : "err", si.last_op == 1 ? "save" : "load", g_p.name.c_str(), ms, si.last_msg);
      break;
    }
    case kShot: {
      char m[640];
      if (nvnHostDevShotDone(m, sizeof m) <= g_p.base) return false;
      *out = fmt("%s (%.0f ms)\n", m, ms);
      break;
    }
    case kFcOn:
      if (hle::freecam::active() != (g_p.want != 0) && dp < 120) return false;
      *out = hle::freecam::active() == (g_p.want != 0) ? fmt("ok freecam %s\n", g_p.want ? "on" : "off") : std::string("err freecam did not switch (no ride?)\n");
      break;
    case kFcPose:
      if (hle::freecam::dev_pending() && dp < 120) return false;
      if (dp < 2) return false;   // the hook applied it: give it one built frame
      *out = hle::freecam::dev_pending() ? std::string("err pose not applied (camera hook not running)\n") : pose_line();
      break;
    case kFreeze: {
      float rel[5], eye[3]; int frozen = -1;
      const bool on = snap_freecam_pose_get(rel, eye, &frozen) != 0;
      if ((hle::freecam::dev_pending() || frozen != g_p.want) && dp < 120 && on) return false;
      *out = frozen == g_p.want ? fmt("ok freeze %s\n", g_p.want ? "on" : "off") : std::string("err freeze not applied\n");
      break;
    }
    case kWait:
      if (nvn::g_presentCount < g_p.base) return false;
      *out = fmt("ok waited %d presents %.0f ms\n", dp, ms);
      break;
    case kInfo:
      if (ms < 500 && dp < 600) return false;
      *out = info_text(ms > 0 ? dp * 1000.0 / ms : 0);
      break;
    default: *out = "err nothing pending\n"; break;
  }
  g_p.op = kNone;
  return true;
}

void dev_bridge_cancel() {
  if (g_p.op == kFcOn || g_p.op == kFcPose || g_p.op == kFreeze) hle::freecam::dev_request(-1, -1, nullptr);
  g_p.op = kNone;
}
