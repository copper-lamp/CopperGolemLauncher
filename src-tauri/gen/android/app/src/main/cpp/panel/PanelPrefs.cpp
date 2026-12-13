// Preference persistence.

#include "PanelPrefs.h"

#include <algorithm>
#include <chrono>
#include <cstdio>
#include <fstream>
#include <sstream>

#include "PanelJson.h"
#include "PanelLog.h"

namespace copper::panel {

namespace {

int ReadInt(const JsonValue &root, const char *key, int fallback, int low, int high) {
    const double value = root.GetNumber(key, static_cast<double>(fallback));
    const int rounded = static_cast<int>(value < 0.0 ? value - 0.5 : value + 0.5);
    return ClampInt(rounded, low, high);
}

bool ReadBool(const JsonValue &root, const char *key, bool fallback) {
    return root.GetBool(key, fallback);
}

std::uint32_t ReadColor(const JsonValue &root, const char *key, std::uint32_t fallback) {
    const JsonValue *value = root.Find(key);
    if (value == nullptr) {
        return fallback;
    }
    if (value->IsNumber()) {
        return static_cast<std::uint32_t>(static_cast<long long>(value->Number()));
    }
    if (value->IsString()) {
        std::string text = value->String();
        if (!text.empty() && text[0] == '#') {
            text.erase(text.begin());
        }
        if (text.size() == 6) {
            text.insert(text.begin(), 'F');
            text.insert(text.begin(), 'F');
        }
        if (text.size() != 8) {
            return fallback;
        }
        char *end = nullptr;
        const unsigned long parsed = std::strtoul(text.c_str(), &end, 16);
        if (end == nullptr || *end != '\0') {
            return fallback;
        }
        return static_cast<std::uint32_t>(parsed);
    }
    return fallback;
}

void WriteColor(JsonWriter &writer, const char *key, std::uint32_t argb) {
    char buffer[16];
    std::snprintf(buffer, sizeof(buffer), "#%08X", static_cast<unsigned int>(argb));
    writer.KeyString(key, buffer);
}

} // namespace

bool PanelPrefs::IsFavorite(const std::string &moduleId) const {
    return std::find(favorites.begin(), favorites.end(), moduleId) != favorites.end();
}

void PanelPrefs::ToggleFavorite(const std::string &moduleId) {
    const auto position = std::find(favorites.begin(), favorites.end(), moduleId);
    if (position != favorites.end()) {
        favorites.erase(position);
        return;
    }
    favorites.push_back(moduleId);
}

void PanelPrefs::ResetAppearance() {
    glassBlur = 60;
    glassBrightness = 100;
    glassOpacity = 100;
    accentSource = 0;
    customAccent = 0xFF737380u;
    palette = 0;
    elementRadius = 8;
    radius = 14;
    textScale = 100;
    panelOpacity = 100;
    buttonSize = 53;
    buttonShape = 1;
    floatingOpacity = 100;
    notificationPosition = 5;
    notificationDuration = 2500;
    notificationLimit = 3;
    notificationProgress = true;
    notificationCompact = false;
}

void PanelPrefs::ResetLayout() {
    width = 100;
    height = 100;
    positionX = 500;
    positionY = 500;
    dim = 10;
    compactMode = false;
    floatingPosition = Vec2{-1.0f, -1.0f};
}

void PanelPrefs::ClampValues() {
    glassBlur = ClampInt(glassBlur, 0, 100);
    glassBrightness = ClampInt(glassBrightness, 0, 100);
    glassOpacity = ClampInt(glassOpacity, 0, 100);
    accentSource = ClampInt(accentSource, 0, 1);
    palette = ClampInt(palette, 0, 8);
    elementRadius = ClampInt(elementRadius, 3, 14);
    radius = ClampInt(radius, 6, 22);
    textScale = ClampInt(textScale, 85, 135);
    panelOpacity = ClampInt(panelOpacity, 70, 100);
    width = ClampInt(width, 55, 100);
    height = ClampInt(height, 55, 100);
    positionX = ClampInt(positionX, 0, 1000);
    positionY = ClampInt(positionY, 0, 1000);
    dim = ClampInt(dim, 0, 60);
    buttonSize = ClampInt(buttonSize, 32, 76);
    buttonShape = ClampInt(buttonShape, 0, 2);
    floatingOpacity = ClampInt(floatingOpacity, 0, 100);
    notificationPosition = ClampInt(notificationPosition, 0, 5);
    notificationDuration = ClampInt(notificationDuration, 1000, 6000);
    notificationLimit = ClampInt(notificationLimit, 1, 4);
    settingsPage = ClampInt(settingsPage, 0, 4);
    if (menuKeybind < 0) {
        menuKeybind = 0;
    }
    if (favorites.size() > 512) {
        favorites.resize(512);
    }
}

bool ParsePrefs(const std::string &text, PanelPrefs &out) {
    JsonValue root;
    std::string error;
    if (!JsonValue::Parse(text, root, &error)) {
        log::Warn("preferences parse failed: %s", error.c_str());
        return false;
    }
    if (!root.IsObject()) {
        return false;
    }

    PanelPrefs prefs;
    prefs.enabled = ReadBool(root, "enabled", true);
    prefs.glassBlur = ReadInt(root, "glass_blur", 60, 0, 100);
    prefs.glassBrightness = ReadInt(root, "glass_brightness", 100, 0, 100);
    prefs.glassOpacity = ReadInt(root, "glass_opacity", 100, 0, 100);
    prefs.accentSource = ReadInt(root, "accent_source", 0, 0, 1);
    prefs.customAccent = ReadColor(root, "custom_accent", 0xFF737380u);
    prefs.palette = ReadInt(root, "palette", 0, 0, 8);
    prefs.elementRadius = ReadInt(root, "element_radius", 8, 3, 14);
    prefs.radius = ReadInt(root, "radius", 14, 6, 22);
    prefs.textScale = ReadInt(root, "text_scale", 100, 85, 135);
    prefs.panelOpacity = ReadInt(root, "panel_opacity", 100, 70, 100);
    prefs.width = ReadInt(root, "width", 100, 55, 100);
    prefs.height = ReadInt(root, "height", 100, 55, 100);
    prefs.positionX = ReadInt(root, "position_x", 500, 0, 1000);
    prefs.positionY = ReadInt(root, "position_y", 500, 0, 1000);
    prefs.dim = ReadInt(root, "dim", 10, 0, 60);
    prefs.compactMode = ReadBool(root, "compact_mode", false);
    prefs.buttonSize = ReadInt(root, "button_size", 53, 32, 76);
    prefs.buttonShape = ReadInt(root, "button_shape", 1, 0, 2);
    prefs.floatingOpacity = ReadInt(root, "floating_opacity", 100, 0, 100);
    prefs.pauseMenuOnly = ReadBool(root, "pause_menu_only", false);
    prefs.notificationPosition = ReadInt(root, "notification_position", 5, 0, 5);
    prefs.notificationDuration = ReadInt(root, "notification_duration", 2500, 1000, 6000);
    prefs.notificationLimit = ReadInt(root, "notification_limit", 3, 1, 4);
    prefs.notificationProgress = ReadBool(root, "notification_progress", true);
    prefs.notificationCompact = ReadBool(root, "notification_compact", false);
    prefs.notificationDisabled = ReadBool(root, "notification_disabled", false);
    prefs.menuKeybind = ReadInt(root, "menu_keybind", 46, 0, 100000);
    prefs.settingsPage = ReadInt(root, "settings_page", 0, 0, 4);

    if (const JsonValue *favorites = root.Find("favorites"); favorites != nullptr && favorites->IsArray()) {
        for (const JsonValue &item : favorites->Items()) {
            if (item.IsString() && !item.String().empty()) {
                prefs.favorites.push_back(item.String());
            }
        }
    }

    if (const JsonValue *positions = root.Find("button_positions"); positions != nullptr && positions->IsObject()) {
        for (const auto &member : positions->Members()) {
            if (!member.second.IsObject()) {
                continue;
            }
            Vec2 position;
            position.x = static_cast<float>(member.second.GetNumber("x", 0.0));
            position.y = static_cast<float>(member.second.GetNumber("y", 0.0));
            prefs.buttonPositions[member.first] = position;
        }
    }

    if (const JsonValue *floating = root.Find("floating_position"); floating != nullptr && floating->IsObject()) {
        prefs.floatingPosition.x = static_cast<float>(floating->GetNumber("x", -1.0));
        prefs.floatingPosition.y = static_cast<float>(floating->GetNumber("y", -1.0));
    }

    prefs.ClampValues();
    out = std::move(prefs);
    return true;
}

std::string SerializePrefs(const PanelPrefs &prefs) {
    JsonWriter writer;
    writer.BeginObject();
    writer.KeyBool("enabled", prefs.enabled);
    writer.KeyNumber("glass_blur", prefs.glassBlur);
    writer.KeyNumber("glass_brightness", prefs.glassBrightness);
    writer.KeyNumber("glass_opacity", prefs.glassOpacity);
    writer.KeyNumber("accent_source", prefs.accentSource);
    WriteColor(writer, "custom_accent", prefs.customAccent);
    writer.KeyNumber("palette", prefs.palette);
    writer.KeyNumber("element_radius", prefs.elementRadius);
    writer.KeyNumber("radius", prefs.radius);
    writer.KeyNumber("text_scale", prefs.textScale);
    writer.KeyNumber("panel_opacity", prefs.panelOpacity);
    writer.KeyNumber("width", prefs.width);
    writer.KeyNumber("height", prefs.height);
    writer.KeyNumber("position_x", prefs.positionX);
    writer.KeyNumber("position_y", prefs.positionY);
    writer.KeyNumber("dim", prefs.dim);
    writer.KeyBool("compact_mode", prefs.compactMode);
    writer.KeyNumber("button_size", prefs.buttonSize);
    writer.KeyNumber("button_shape", prefs.buttonShape);
    writer.KeyNumber("floating_opacity", prefs.floatingOpacity);
    writer.KeyBool("pause_menu_only", prefs.pauseMenuOnly);
    writer.KeyNumber("notification_position", prefs.notificationPosition);
    writer.KeyNumber("notification_duration", prefs.notificationDuration);
    writer.KeyNumber("notification_limit", prefs.notificationLimit);
    writer.KeyBool("notification_progress", prefs.notificationProgress);
    writer.KeyBool("notification_compact", prefs.notificationCompact);
    writer.KeyBool("notification_disabled", prefs.notificationDisabled);
    writer.KeyNumber("menu_keybind", prefs.menuKeybind);
    writer.KeyNumber("settings_page", prefs.settingsPage);

    writer.Key("favorites");
    writer.BeginArray();
    for (const std::string &favorite : prefs.favorites) {
        writer.String(favorite);
    }
    writer.EndArray();

    writer.Key("button_positions");
    writer.BeginObject();
    for (const auto &entry : prefs.buttonPositions) {
        writer.Key(entry.first);
        writer.BeginObject();
        writer.KeyNumber("x", entry.second.x);
        writer.KeyNumber("y", entry.second.y);
        writer.EndObject();
    }
    writer.EndObject();

    writer.Key("floating_position");
    writer.BeginObject();
    writer.KeyNumber("x", prefs.floatingPosition.x);
    writer.KeyNumber("y", prefs.floatingPosition.y);
    writer.EndObject();

    writer.EndObject();
    return writer.Take();
}

PrefsStore::~PrefsStore() { Stop(); }

void PrefsStore::Start(const std::string &path) {
    std::lock_guard<std::mutex> lock(mMutex);
    if (mRunning) {
        return;
    }
    mPath = path;
    mRunning = true;
    mThread = std::thread([this] { WorkerLoop(); });
}

void PrefsStore::Stop() {
    {
        std::lock_guard<std::mutex> lock(mMutex);
        if (!mRunning) {
            return;
        }
        mRunning = false;
    }
    mWake.notify_all();
    if (mThread.joinable()) {
        mThread.join();
    }
}

PanelPrefs PrefsStore::Load() const {
    std::lock_guard<std::mutex> lock(mMutex);
    if (mPath.empty()) {
        return mPrefs;
    }
    std::ifstream stream(mPath, std::ios::binary);
    if (!stream.is_open()) {
        return mPrefs;
    }
    std::ostringstream buffer;
    buffer << stream.rdbuf();
    PanelPrefs parsed;
    if (ParsePrefs(buffer.str(), parsed)) {
        return parsed;
    }
    return mPrefs;
}

void PrefsStore::Store(const PanelPrefs &prefs) {
    std::lock_guard<std::mutex> lock(mMutex);
    mPrefs = prefs;
    mPrefs.ClampValues();
    mDirty = true;
    ++mGeneration;
    mWake.notify_all();
}

void PrefsStore::FlushNow() {
    std::unique_lock<std::mutex> lock(mMutex);
    if (!mRunning) {
        return;
    }
    mFlushing = true;
    ++mGeneration;
    mWake.notify_all();
    mWake.wait(lock, [this] { return !mFlushing || !mRunning; });
}

void PrefsStore::WorkerLoop() {
    for (;;) {
        PanelPrefs snapshot;
        std::string path;
        unsigned long long generation = 0;
        {
            std::unique_lock<std::mutex> lock(mMutex);
            mWake.wait(lock, [this] { return !mRunning || mDirty || mFlushing; });
            if (!mRunning) {
                return;
            }
            // Debounce: keep postponing while the panel keeps mutating the document.
            auto deadline = std::chrono::steady_clock::now() + std::chrono::milliseconds(250);
            unsigned long long seen = mGeneration;
            for (;;) {
                if (mWake.wait_until(lock, deadline) == std::cv_status::timeout) {
                    break;
                }
                if (!mRunning) {
                    return;
                }
                if (mFlushing) {
                    break;
                }
                if (mGeneration != seen) {
                    seen = mGeneration;
                    deadline = std::chrono::steady_clock::now() + std::chrono::milliseconds(250);
                }
            }
            snapshot = mPrefs;
            path = mPath;
            generation = mGeneration;
            mDirty = false;
        }

        if (!path.empty()) {
            const std::string temporary = path + ".tmp";
            std::ofstream stream(temporary, std::ios::binary | std::ios::trunc);
            if (stream.is_open()) {
                stream << SerializePrefs(snapshot);
                stream.flush();
                stream.close();
                std::remove(path.c_str());
                std::rename(temporary.c_str(), path.c_str());
            } else {
                log::Warn("preferences write failed: %s", path.c_str());
            }
        }

        {
            std::lock_guard<std::mutex> lock(mMutex);
            if (mGeneration != generation) {
                mDirty = true;
            }
            if (mFlushing && !mDirty) {
                mFlushing = false;
                mWake.notify_all();
            }
        }
    }
}

} // namespace copper::panel
