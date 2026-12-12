// In-game overlay layer implementation.

#include "PanelHudLayer.h"

#include <algorithm>
#include <cmath>
#include <cstring>
#include <filesystem>
#include <fstream>

#include "PanelJni.h"
#include "PanelLog.h"
#include "pl/runtime/GameHooks.h"
#include "pl/runtime/InputBridge.h"
#include "pl/runtime/ModMenuBridge.h"

namespace copper::panel {

namespace {

constexpr std::uint64_t kFloatingId = 0x0F10A71Dull;

std::uint64_t HashString(const std::string &value) {
    std::uint64_t hash = 1469598103934665603ull;
    for (const char character : value) {
        hash ^= static_cast<unsigned char>(character);
        hash *= 1099511628211ull;
    }
    return hash;
}

std::uint32_t FloatBitsToUint(float value) {
    std::uint32_t bits = 0;
    std::memcpy(&bits, &value, sizeof(bits));
    return bits;
}

void ReplaceAll(std::string &text, const char *needle, const std::string &replacement) {
    const std::size_t length = std::strlen(needle);
    std::size_t position = 0;
    while ((position = text.find(needle, position)) != std::string::npos) {
        text.replace(position, length, replacement);
        position += replacement.size();
    }
}

float AutoWidthScale(std::size_t labelLength) {
    if (labelLength <= 1) {
        return 1.0f;
    }
    if (labelLength == 2) {
        return 1.25f;
    }
    if (labelLength <= 4) {
        return 1.8f;
    }
    if (labelLength <= 6) {
        return 2.2f;
    }
    if (labelLength <= 8) {
        return 2.6f;
    }
    return 3.0f;
}

std::string UpperFirst(const std::string &value) {
    if (value.empty()) {
        return value;
    }
    std::string result = value.substr(0, 1);
    if (result[0] >= 'a' && result[0] <= 'z') {
        result[0] = static_cast<char>(result[0] - 'a' + 'A');
    }
    return result;
}

std::string SanitizeFileName(const std::string &value) {
    std::string result;
    result.reserve(value.size());
    for (const char character : value) {
        const bool safe = (character >= 'a' && character <= 'z') || (character >= 'A' && character <= 'Z') ||
                          (character >= '0' && character <= '9') || character == '-' || character == '_';
        result.push_back(safe ? character : '_');
    }
    if (result.empty()) {
        result = "font";
    }
    return result;
}

} // namespace

float ResolveHudCoordinate(float value, float extent, float centre) {
    if (value <= -19000.0f) {
        return centre + (value + 20000.0f);
    }
    if (value <= -9000.0f) {
        return extent + (value + 10000.0f);
    }
    return value;
}

// ----------------------------------------------------------------- fonts

void FontProvider::SetCacheDirectory(std::string directory) { mCacheDirectory = std::move(directory); }

int FontProvider::Handle(Ui &ui, Registry &registry, const std::string &fontId, int weight) {
    if (fontId.empty()) {
        return ui.FontHandle(std::string(), weight);
    }
    const auto resolved = mResolved.find(fontId);
    if (resolved == mResolved.end()) {
        bool ok = false;
        if (!mCacheDirectory.empty()) {
            std::vector<unsigned char> bytes;
            if (registry.RegisteredFont(fontId, bytes) && !bytes.empty()) {
                std::error_code error;
                std::filesystem::create_directories(mCacheDirectory, error);
                const std::string path = mCacheDirectory + "/" + SanitizeFileName(fontId) + ".ttf";
                std::ofstream stream(path, std::ios::binary | std::ios::trunc);
                if (stream.is_open()) {
                    stream.write(reinterpret_cast<const char *>(bytes.data()), static_cast<std::streamsize>(bytes.size()));
                    stream.close();
                    Jni::RegisterFontFile(fontId, path);
                    ok = true;
                }
            }
        }
        if (!ok) {
            log::Warn("mod font %s unavailable; falling back to the system face", fontId.c_str());
        }
        mResolved[fontId] = ok;
    }
    return ui.FontHandle(fontId, weight);
}

// ---------------------------------------------------------- notifications

void Notifications::Notify(const NotificationRequest &request) {
    for (NotificationItem &item : mItems) {
        if (item.id == request.id) {
            item.title = request.title;
            item.message = request.message;
            item.icon = request.icon;
            item.age = 0.0f;
            item.closing = false;
            item.appear.Configure(springs::kNotificationIn);
            return;
        }
    }
    NotificationItem item;
    item.id = request.id;
    item.title = request.title;
    item.message = request.message;
    item.icon = request.icon;
    item.position = -1;
    item.appear.Configure(springs::kNotificationIn);
    item.appear.Snap(0.0f);
    mItems.push_back(std::move(item));
}

void Notifications::Update(float deltaSeconds, const PanelPrefs &prefs) {
    for (NotificationItem &item : mItems) {
        if (item.position < 0) {
            item.position = prefs.notificationPosition;
            item.duration = static_cast<float>(prefs.notificationDuration) / 1000.0f;
        }
        item.age += deltaSeconds;
        if (!item.closing && item.age >= item.duration) {
            item.closing = true;
            item.appear.Configure(springs::kNotificationOut);
        }
        item.appear.Step(item.closing ? 0.0f : 1.0f, deltaSeconds);
    }
    mItems.erase(std::remove_if(mItems.begin(), mItems.end(),
                                [](const NotificationItem &item) { return item.closing && item.appear.Value() < 0.02f; }),
                 mItems.end());
}

void Notifications::Draw(Ui &ui, const PanelPrefs &prefs, const Metrics &metrics) {
    if (mItems.empty()) {
        return;
    }
    const Tokens &tokens = ui.GetTheme().Popup();
    const float compact = prefs.notificationCompact ? 1.0f : 0.0f;
    const float maxWidth = metrics.Dp(compact > 0.5f ? 200.0f : 240.0f);
    const float minWidth = std::max(metrics.Dp(160.0f), static_cast<float>(metrics.width) - metrics.Dp(40.0f));
    const float width = std::min(maxWidth, minWidth);
    const float paddingX = metrics.Dp(10.0f);
    const float paddingY = metrics.Dp(8.0f);
    const float iconSize = metrics.Dp(26.0f);
    const float titleHeight = metrics.Sp(13.0f) * 1.35f;
    const float messageHeight = metrics.Sp(11.0f) * 1.35f;
    const float gap = metrics.Dp(4.0f);

    // Stack per column: top rows grow downwards, bottom rows upwards.
    float topCursor[3] = {metrics.insetTop + metrics.Dp(8.0f), metrics.insetTop + metrics.Dp(8.0f),
                          metrics.insetTop + metrics.Dp(8.0f)};
    float bottomCursor[3] = {static_cast<float>(metrics.height) - metrics.insetBottom - metrics.Dp(8.0f),
                             static_cast<float>(metrics.height) - metrics.insetBottom - metrics.Dp(8.0f),
                             static_cast<float>(metrics.height) - metrics.insetBottom - metrics.Dp(8.0f)};

    for (NotificationItem &item : mItems) {
        const bool hasMessage = !item.message.empty() && compact < 0.5f;
        const float height = paddingY * 2.0f + titleHeight + (hasMessage ? gap + messageHeight : 0.0f);
        const int column = std::clamp(item.position % 3, 0, 2);
        const bool bottom = item.position >= 3;

        float x = metrics.insetLeft + metrics.Dp(12.0f);
        if (column == 1) {
            x = (static_cast<float>(metrics.width) - width) * 0.5f;
        } else if (column == 2) {
            x = static_cast<float>(metrics.width) - metrics.insetRight - width - metrics.Dp(12.0f);
        }

        const float appear = std::clamp(item.appear.Value(), 0.0f, 1.2f);
        const float slide = (1.0f - appear) * metrics.Dp(item.closing ? 8.0f : 10.0f) * (bottom ? 1.0f : -1.0f);
        float y = 0.0f;
        if (bottom) {
            bottomCursor[column] -= height;
            y = bottomCursor[column];
            bottomCursor[column] -= metrics.Dp(8.0f);
        } else {
            y = topCursor[column];
            topCursor[column] += height + metrics.Dp(8.0f);
        }
        if (y < metrics.insetTop || y + height > static_cast<float>(metrics.height) - metrics.insetBottom) {
            continue;
        }

        const Rect card{x, y + slide, width, height};
        const float radius = std::min(metrics.Dp(10.0f), metrics.Dp(prefs.radius));
        Shadow shadow;
        shadow.color = Color{0.0f, 0.0f, 0.0f, 0.34f * appear};
        shadow.blur = metrics.Dp(14.0f);
        shadow.offsetY = metrics.Dp(4.0f);
        ui.FillShadowed(card, radius, tokens.glass.fallback.ScaledAlpha(0.0f), shadow);
        GlassStyle style = tokens.glass;
        style.radius = radius;
        ui.DrawGlass(card, style, appear);

        const float iconY = card.y + (card.h - iconSize) * 0.5f;
        ui.DrawIcon(item.icon, Rect{card.x + paddingX, iconY, iconSize, iconSize}, tokens.accent.ScaledAlpha(appear));

        const float textX = card.x + paddingX + iconSize + metrics.Dp(8.0f);
        const float textWidth = card.w - (textX - card.x) - paddingX - metrics.Dp(10.0f);
        const Rect titleBox{textX, card.y + paddingY, textWidth, titleHeight};
        ui.DrawTextInBox(item.title, titleBox, 13.0f, tokens.onSurface.ScaledAlpha(appear), 500);
        if (hasMessage) {
            const Rect messageBox{textX, titleBox.Bottom() + gap, textWidth, messageHeight};
            ui.DrawTextInBox(item.message, messageBox, 11.0f, tokens.onSurfaceVariant.ScaledAlpha(appear), 400);
        }

        // Status dot.
        const float dotRadius = metrics.Dp(2.5f);
        ui.FillRounded(Rect{card.Right() - paddingX - dotRadius * 2.0f, card.y + paddingY + metrics.Dp(3.0f),
                            dotRadius * 2.0f, dotRadius * 2.0f},
                       dotRadius, tokens.accent.ScaledAlpha(appear));

        if (prefs.notificationProgress && !item.closing) {
            const float remaining = 1.0f - std::clamp(item.age / std::max(0.1f, item.duration), 0.0f, 1.0f);
            const float barHeight = metrics.Dp(2.0f);
            const Rect bar{card.x + radius * 0.5f, card.Bottom() - barHeight, (card.w - radius) * remaining, barHeight};
            ui.FillRounded(bar, barHeight * 0.5f, tokens.accent.ScaledAlpha(0.85f * appear));
        }
    }
}

// -------------------------------------------------------------- hud layer

HudLayer::HudLayer(Ui &ui, Registry &registry, ImageStore &images, PanelPrefs &prefs)
    : mUi(ui), mRegistry(registry), mImages(images), mPrefs(prefs) {}

void HudLayer::ResetState() {
    mButtons.clear();
    mFloating = FloatingState{};
    mNotifications.Clear();
}

void HudLayer::InvalidateIconTextures() {
    for (auto &[id, state] : mButtons) {
        state.iconResolved = false;
        state.hasIcon = false;
        state.iconTexture = 0;
        state.activeIconTexture = 0;
    }
}

bool HudLayer::HasOverlayContent() const { return !mButtons.empty(); }

void HudLayer::AppendRegions(const Metrics &metrics, std::vector<Rect> &out) const {
    for (const ButtonEntry &entry : mRegistry.Buttons()) {
        if (!entry.defaultVisible || !entry.moduleEnabled) {
            continue;
        }
        const auto found = mButtons.find(entry.id);
        if (found == mButtons.end() || !found->second.wasVisible) {
            continue;
        }
        out.push_back(ButtonRect(entry, found->second, metrics));
    }
}

bool HudLayer::FloatingVisible(bool editorMode) const {
    if (editorMode) {
        return false;
    }
    if (pl::runtime::IsFloatingMenuButtonHidden()) {
        return false;
    }
    if (mPrefs.pauseMenuOnly) {
        return pl::runtime::IsPauseMenuOpen() && pl::runtime::IsShowingMenu();
    }
    return true;
}

Rect HudLayer::FloatingRect(const Metrics &metrics) const {
    const float size = metrics.Dp(static_cast<float>(mPrefs.buttonSize));
    Vec2 position = mFloating.position;
    if (position.x < 0.0f || position.y < 0.0f) {
        position = mPrefs.floatingPosition;
    }
    if (position.x < 0.0f || position.y < 0.0f) {
        position = Vec2{50.0f, 150.0f};
    }
    position.x = Clamp(position.x, 0.0f, std::max(0.0f, static_cast<float>(metrics.width) - size));
    position.y = Clamp(position.y, 0.0f, std::max(0.0f, static_cast<float>(metrics.height) - size));
    return Rect{position.x, position.y, size, size};
}

ExternalButtonState &HudLayer::StateFor(const ButtonEntry &entry) {
    ExternalButtonState &state = mButtons[entry.id];
    if (state.label.empty()) {
        if (!entry.label.empty()) {
            state.label = entry.label;
        } else {
            state.label = UpperFirst(entry.displayName);
        }
    }
    state.press.Configure(springs::kPress);
    return state;
}

Rect HudLayer::ButtonRect(const ButtonEntry &entry, const ExternalButtonState &state, const Metrics &metrics) const {
    const float base = metrics.Dp(static_cast<float>(mPrefs.buttonSize));
    const float widthScale = entry.widthScale > 0.0f ? entry.widthScale : AutoWidthScale(state.label.size());
    const float heightScale = entry.heightScale > 0.0f ? entry.heightScale : 1.0f;
    return Rect{state.position.x, state.position.y, base * widthScale, base * heightScale};
}

void HudLayer::ResolveIcon(const ButtonEntry &entry, ExternalButtonState &state, float sizePx) {
    if (state.iconResolved) {
        return;
    }
    state.iconResolved = true;
    const int size = std::max(8, static_cast<int>(sizePx));
    for (int pass = 0; pass < 2; ++pass) {
        const bool active = pass == 1;
        std::vector<unsigned char> bytes;
        GLuint texture = 0;
        if (mRegistry.ButtonIconBytes(entry.id, size, active, bytes) && !bytes.empty()) {
            const std::string key = "btn:" + entry.id + (active ? ":a" : ":n");
            if (entry.iconFormat == pl::modmenu::ButtonIconFormat::Resource) {
                std::string names(bytes.begin(), bytes.end());
                const std::vector<std::string> parts = SplitString(names, ',');
                const std::size_t index = std::min<std::size_t>(active ? 1 : 0, parts.size() - 1);
                const std::string name = TrimAscii(parts.empty() ? std::string() : parts[index]);
                if (!name.empty()) {
                    texture = mImages.FromResource(key, name);
                }
            } else {
                texture = mImages.FromEncoded(key, bytes.data(), bytes.size());
            }
        }
        if (active) {
            state.activeIconTexture = texture;
        } else {
            state.iconTexture = texture;
        }
    }
    state.hasIcon = state.iconTexture != 0 || state.activeIconTexture != 0;
}

void HudLayer::SendKey(const ButtonEntry &entry, bool down) {
    if (entry.androidKeyCode > 0) {
        pl::runtime::DispatchKeyEvent(entry.androidKeyCode, 0, down);
    }
}

bool HudLayer::Update(const Metrics &metrics, bool panelOpen, bool editorMode, bool hudVisible) {
    bool openMenu = false;
    const Pointer &pointer = mUi.PointerState();

    // ---- floating menu button
    if (!panelOpen && FloatingVisible(editorMode)) {
        const Rect rect = FloatingRect(metrics);
        (void)mUi.Claim(rect, kFloatingId);
        if (mUi.Owns(kFloatingId)) {
            if (!pointer.cancelled && pointer.dragging && !mFloating.dragging) {
                mFloating.dragging = true;
                mFloating.dragOffset = Vec2{rect.x - pointer.downPosition.x, rect.y - pointer.downPosition.y};
            }
            if (mFloating.dragging && !pointer.cancelled) {
                mFloating.position = Vec2{
                    Clamp(pointer.position.x + mFloating.dragOffset.x, 0.0f,
                          std::max(0.0f, static_cast<float>(metrics.width) - rect.w)),
                    Clamp(pointer.position.y + mFloating.dragOffset.y, 0.0f,
                          std::max(0.0f, static_cast<float>(metrics.height) - rect.h))};
            }
            if (pointer.released) {
                if (mFloating.dragging) mPrefs.floatingPosition = mFloating.position;
                else if (!pointer.longPressed && rect.Contains(pointer.position)) openMenu = true;
            } else if (pointer.cancelled) {
                mFloating.position = mPrefs.floatingPosition;
            }
            if (!pointer.down) mFloating.dragging = false;
        }
        mFloating.press.Configure(springs::kPress);
        mFloating.press.Step(mUi.Owns(kFloatingId) && pointer.down ? 1.0f : 0.0f, 1.0f / 60.0f);
    }

    // ---- external mod buttons
    const auto &buttons = mRegistry.Buttons();
    std::size_t stackIndex = 0;
    for (const ButtonEntry &entry : buttons) {
        ExternalButtonState &state = StateFor(entry);
        const bool visible = hudVisible && !panelOpen && entry.defaultVisible && entry.moduleEnabled;
        if (!visible) {
            if (state.wasVisible) {
                if (entry.behavior == pl::modmenu::ButtonBehavior::Hold && state.pressed) {
                    mRegistry.DispatchButton(entry.id, pl::modmenu::ButtonEvent::Up, 0.0f);
                    SendKey(entry, false);
                    state.pressed = false;
                    state.active = false;
                } else if (entry.behavior == pl::modmenu::ButtonBehavior::Toggle && state.active) {
                    mRegistry.DispatchButton(entry.id, pl::modmenu::ButtonEvent::StateChanged, 0.0f);
                    state.active = false;
                }
            }
            state.wasVisible = false;
            continue;
        }
        state.wasVisible = true;

        const Rect rect = ButtonRect(entry, state, metrics);
        if (!state.positionResolved) {
            const auto stored = mPrefs.buttonPositions.find(entry.id);
            if (stored != mPrefs.buttonPositions.end()) {
                state.position = stored->second;
            } else {
                state.position = Vec2{static_cast<float>(metrics.width) - metrics.insetRight - rect.w - metrics.Dp(12.0f),
                                      metrics.insetTop + metrics.Dp(96.0f) +
                                          static_cast<float>(stackIndex) * (rect.h + metrics.Dp(8.0f))};
            }
            state.positionResolved = true;
        }
        ++stackIndex;

        const std::uint64_t id = HashString(entry.id);
        const bool owns = mUi.Claim(rect, id);
        const bool releasedInside = mUi.Owns(id) && pointer.released &&
                                    !pointer.dragging && rect.Contains(pointer.position);

        if (owns && pointer.longPressed && !state.dragging) {
            state.dragging = true;
            state.dragOffset = Vec2{state.position.x - pointer.downPosition.x, state.position.y - pointer.downPosition.y};
        }
        if (state.dragging) {
            if (owns && pointer.down) {
                state.position = Vec2{pointer.position.x + state.dragOffset.x, pointer.position.y + state.dragOffset.y};
            } else if (!pointer.down) {
                state.dragging = false;
                mPrefs.buttonPositions[entry.id] = state.position;
            }
        } else {
            switch (entry.behavior) {
            case pl::modmenu::ButtonBehavior::Hold:
                if (owns && !state.pressed) {
                    state.pressed = true;
                    state.active = true;
                    mRegistry.DispatchButton(entry.id, pl::modmenu::ButtonEvent::Down, 1.0f);
                    SendKey(entry, true);
                } else if (!owns && state.pressed) {
                    state.pressed = false;
                    state.active = false;
                    mRegistry.DispatchButton(entry.id, pl::modmenu::ButtonEvent::Up, 0.0f);
                    SendKey(entry, false);
                }
                break;
            case pl::modmenu::ButtonBehavior::Toggle:
                if (releasedInside) {
                    state.active = !state.active;
                    mRegistry.DispatchButton(entry.id, pl::modmenu::ButtonEvent::StateChanged,
                                             state.active ? 1.0f : 0.0f);
                    SendKey(entry, true);
                    SendKey(entry, false);
                }
                break;
            case pl::modmenu::ButtonBehavior::Click:
            default:
                if (releasedInside) {
                    mRegistry.DispatchButton(entry.id, pl::modmenu::ButtonEvent::Click, 1.0f);
                    SendKey(entry, true);
                    SendKey(entry, false);
                }
                break;
            }

            if (owns && state.active && pointer.moved &&
                (entry.behavior == pl::modmenu::ButtonBehavior::Hold ||
                 entry.behavior == pl::modmenu::ButtonBehavior::Toggle)) {
                mRegistry.DispatchButton(entry.id, pl::modmenu::ButtonEvent::Scroll,
                                         -pointer.delta.y / std::max(1.0f, metrics.density) / 20.0f);
            }
        }

        state.press.Configure(springs::kPress);
        state.press.Step(owns && pointer.down ? 1.0f : 0.0f, 1.0f / 60.0f);
    }

    return openMenu;
}

void HudLayer::DrawCommands(const Metrics &metrics, std::vector<CommandBounds> *bounds) {
    const auto &commands = mRegistry.Commands();
    const float screenW = static_cast<float>(metrics.width);
    const float screenH = static_cast<float>(metrics.height);
    const float centreX = screenW * 0.5f;
    const float centreY = screenH * 0.5f;

    for (std::size_t index = 0; index < commands.size(); ++index) {
        const HudCommand &command = commands[index];
        const float x = ResolveHudCoordinate(command.x, screenW, centreX);
        const float y = ResolveHudCoordinate(command.y, screenH, centreY);
        const Color color = Color::FromArgb(command.color);
        CommandBounds entry;
        entry.index = index;
        entry.moduleId = command.moduleId;

        switch (command.type) {
        case pl::modmenu::DrawCommandType::Text: {
            const float size = command.size > 0.0f ? command.size : metrics.Sp(12.0f);
            std::string text = command.text;
            if (text.find("{DISPLAY_SIZE}") != std::string::npos) {
                ReplaceAll(text, "{DISPLAY_SIZE}", std::to_string(metrics.width) + "x" + std::to_string(metrics.height));
            }
            const int handle = mFonts.Handle(mUi, mRegistry, command.fontId, 400);
            const float advance = mUi.MeasureTextPx(text, size, 400, handle);
            const TextMetrics *metricsText = mUi.GetAtlas().Metrics(handle, size);
            const float ascent = metricsText != nullptr ? metricsText->ascent : -size * 0.8f;
            const float descent = metricsText != nullptr ? metricsText->descent : size * 0.22f;

            float left = x;
            float baseline = y;
            if (command.w > 0.0f && command.h > 0.0f) {
                left = x + (command.w - advance) * 0.5f;
                baseline = y + (command.h - (descent - ascent)) * 0.5f - ascent;
            } else if (command.w <= -2.0f) {
                left = x - advance * 0.5f;
            } else if (command.w <= -1.0f) {
                left = x - advance;
            }

            const std::uint32_t background = FloatBitsToUint(command.x3);
            if (background != 0) {
                const Rect box{left - 4.0f, baseline - size * 0.9f, advance + 8.0f, size + 4.0f};
                mUi.FillRounded(box, 0.0f, Color::FromArgb(background));
            }

            // Text shadow: a single offset pass keeps the cost flat while still
            // separating the glyphs from bright backgrounds.
            mUi.DrawTextPx(text, left + 1.0f, baseline + 1.0f, size, Color{0.0f, 0.0f, 0.0f, 0.55f * color.a}, 400,
                           TextAlign::Left, handle);
            mUi.DrawTextPx(text, left, baseline, size, color, 400, TextAlign::Left, handle);

            entry.bounds = Rect{left, baseline + ascent, advance, descent - ascent};
            entry.draggable = true;
            break;
        }
        case pl::modmenu::DrawCommandType::Rect: {
            const Rect rect{x, y, command.w, command.h};
            mUi.StrokeRounded(rect, command.x3 > 0.0f ? command.x3 : 0.0f, color, 1.0f);
            entry.bounds = rect;
            entry.draggable = true;
            break;
        }
        case pl::modmenu::DrawCommandType::RectFilled: {
            const Rect rect{x, y, command.w, command.h};
            mUi.FillRounded(rect, command.x3 > 0.0f ? command.x3 : 0.0f, color);
            entry.bounds = rect;
            entry.draggable = true;
            break;
        }
        case pl::modmenu::DrawCommandType::Line: {
            const Vec2 from{x, y};
            const Vec2 to{ResolveHudCoordinate(command.w, screenW, centreX), ResolveHudCoordinate(command.h, screenH, centreY)};
            mUi.DrawLine(from, to, color, command.size > 0.0f ? command.size : 1.0f);
            entry.bounds = Rect{std::min(from.x, to.x), std::min(from.y, to.y), std::fabs(to.x - from.x),
                                std::fabs(to.y - from.y)};
            entry.draggable = false;
            break;
        }
        case pl::modmenu::DrawCommandType::CircleFilled: {
            const float radius = command.size;
            mUi.FillRounded(Rect{x - radius, y - radius, radius * 2.0f, radius * 2.0f}, radius, color);
            entry.bounds = Rect{x - radius, y - radius, radius * 2.0f, radius * 2.0f};
            entry.draggable = false;
            break;
        }
        case pl::modmenu::DrawCommandType::TriangleFilled: {
            const Vec2 a{x, y};
            const Vec2 b{ResolveHudCoordinate(command.w, screenW, centreX), ResolveHudCoordinate(command.h, screenH, centreY)};
            const Vec2 c{ResolveHudCoordinate(command.x3, screenW, centreX),
                         ResolveHudCoordinate(command.y3, screenH, centreY)};
            mUi.DrawTriangle(a, b, c, color);
            entry.bounds = Rect{std::min({a.x, b.x, c.x}), std::min({a.y, b.y, c.y}),
                                std::max({a.x, b.x, c.x}) - std::min({a.x, b.x, c.x}),
                                std::max({a.y, b.y, c.y}) - std::min({a.y, b.y, c.y})};
            entry.draggable = false;
            break;
        }
        case pl::modmenu::DrawCommandType::Image: {
            const Rect rect{x, y, command.w, command.h};
            if (!command.imageId.empty()) {
                std::vector<unsigned char> pixels;
                int width = 0;
                int height = 0;
                const std::string key = "img:" + command.imageId;
                const ImageEntry *cached = mImages.Find(key);
                if (cached == nullptr && mRegistry.RegisteredImage(command.imageId, pixels, width, height)) {
                    mImages.FromRgba(key, pixels.data(), width, height);
                    cached = mImages.Find(key);
                }
                if (cached != nullptr) {
                    mUi.GetRenderer().DrawImage(cached->texture, rect);
                }
            }
            entry.bounds = rect;
            entry.draggable = true;
            break;
        }
        default:
            break;
        }

        if (bounds != nullptr) {
            bounds->push_back(std::move(entry));
        }
    }
}

void HudLayer::DrawExternalButtons(const Metrics &metrics) {
    const auto &buttons = mRegistry.Buttons();
    for (const ButtonEntry &entry : buttons) {
        if (!entry.defaultVisible || !entry.moduleEnabled) {
            continue;
        }
        const auto found = mButtons.find(entry.id);
        if (found == mButtons.end() || !found->second.wasVisible) {
            continue;
        }
        ExternalButtonState &state = found->second;
        const Rect rect = ButtonRect(entry, state, metrics);
        ResolveIcon(entry, state, std::min(rect.w, rect.h) * 0.6f);

        std::uint32_t normalBg = 0xFF8B8B8Bu;
        std::uint32_t activeBg = 0xFFC6C6C6u;
        std::uint32_t border = 0xFF373737u;
        std::uint32_t text = 0xFF373737u;
        std::uint32_t activeText = 0xFF1F1F1Fu;
        float corner = metrics.Dp(2.0f);
        if (entry.stylePreset == pl::modmenu::ButtonStylePreset::Accent) {
            normalBg = 0xCC24282Cu;
            activeBg = 0xFF4AE0A0u;
            border = 0x994AE0A0u;
            text = 0xFFFFFFFFu;
            activeText = 0xFF000000u;
            corner = metrics.Dp(8.0f);
        }
        if (entry.normalBgColor != 0) normalBg = entry.normalBgColor;
        if (entry.activeBgColor != 0) activeBg = entry.activeBgColor;
        if (entry.borderColor != 0) border = entry.borderColor;
        if (entry.textColor != 0) text = entry.textColor;
        if (entry.activeTextColor != 0) activeText = entry.activeTextColor;

        const float press = std::clamp(state.press.Value(), 0.0f, 1.0f);
        const Rect draw = ScaledAroundCenter(rect, 1.0f - 0.06f * press);
        const Color background = Color::FromArgb(state.active ? activeBg : normalBg);
        const Color borderColor = Color::FromArgb(border);
        const Color ink = Color::FromArgb(state.active ? activeText : text);

        Shadow shadow;
        shadow.color = Color{0.0f, 0.0f, 0.0f, 0.30f};
        shadow.blur = metrics.Dp(8.0f);
        shadow.offsetY = metrics.Dp(2.0f);
        mUi.FillShadowed(draw, corner, background, shadow);
        mUi.StrokeRounded(draw, corner, borderColor, metrics.Dp(2.0f));

        GLuint texture = state.active && state.activeIconTexture != 0 ? state.activeIconTexture : state.iconTexture;
        const bool drawIcon = texture != 0;
        if (drawIcon) {
            const float iconSize = std::min(draw.w, draw.h) * 0.62f;
            const Rect iconRect{draw.CenterX() - iconSize * 0.5f, draw.CenterY() - iconSize * 0.5f, iconSize, iconSize};
            mUi.GetRenderer().DrawImage(texture, iconRect);
        }
        if (!drawIcon || !entry.hideLabelWhenIconPresent) {
            if (drawIcon) {
                // Icon plus label: keep the label under the icon.
                const Rect labelRect{draw.x, draw.y + draw.h * 0.62f, draw.w, draw.h * 0.38f};
                mUi.DrawTextInBox(state.label, labelRect, 10.0f, ink, 500, TextAlign::Center);
            } else {
                mUi.DrawTextInBox(state.label, draw, 13.0f, ink, 500, TextAlign::Center);
            }
        }
    }
}

void HudLayer::DrawFloatingButton(const Metrics &metrics) {
    const Rect rect = FloatingRect(metrics);
    const float press = std::clamp(mFloating.press.Value(), 0.0f, 1.0f);
    const Rect draw = ScaledAroundCenter(rect, 1.0f - 0.08f * press);
    const float opacity = static_cast<float>(mPrefs.floatingOpacity) / 100.0f;
    if (opacity <= 0.01f) {
        return;
    }

    Shadow shadow;
    shadow.color = Color{0.0f, 0.0f, 0.0f, 0.32f * opacity};
    shadow.blur = metrics.Dp(12.0f);
    shadow.offsetY = metrics.Dp(4.0f);

    if (mPrefs.buttonShape != 2) {
        const float radius = mPrefs.buttonShape == 1 ? draw.w * 0.5f : metrics.Dp(10.0f);
        mUi.FillShadowed(draw, radius, Color{1.0f, 1.0f, 1.0f, opacity}, shadow);
    }
    const float size = draw.w * 0.68f;
    const Rect icon{draw.CenterX() - size * 0.5f, draw.CenterY() - size * 0.5f, size, size};
    if (const GLuint texture = mImages.FromResource("copper-panel-brand", "copper_panel_golem")) {
        mUi.GetRenderer().DrawImage(texture, icon, Color{1.0f, 1.0f, 1.0f, opacity});
    } else {
        mUi.DrawIcon(Icon::LayoutGrid, icon, Color{0.09f, 0.10f, 0.12f, opacity});
    }
}

} // namespace copper::panel
