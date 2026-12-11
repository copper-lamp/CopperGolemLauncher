// Diagnostics for the in-game panel.
//
// The panel shares the game process, so every log line goes both to logcat and
// to `<instance files dir>/logs/inject.log`. The file is append-only and opened
// lazily; a failure to write must never take the game down.

#pragma once

namespace copper::panel::log {

void SetLogFile(const char *path);

void Info(const char *format, ...);
void Warn(const char *format, ...);
void Error(const char *format, ...);

/** Number of lines written since process start; used by the panel self-check. */
unsigned long long WrittenLines();

} // namespace copper::panel::log
