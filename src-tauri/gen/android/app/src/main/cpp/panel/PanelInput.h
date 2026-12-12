// Input routing between the Android main thread and the render thread.
//
// Touches and keys arrive on the main thread, where the panel must answer
// "does this event belong to the panel?" synchronously so the game can skip it.
// The render thread publishes the interactive regions and a few flags after each
// frame; the main thread only reads them. The actual widget handling happens on
// the render thread from the queued events.

#pragma once

#include <deque>
#include <map>
#include <mutex>
#include <string>
#include <vector>

#include "PanelTypes.h"

namespace copper::panel {

struct Pointer {
    bool down = false;
    bool pressed = false;
    bool released = false;
    bool cancelled = false;
    bool moved = false;
    bool dragging = false;
    bool longPressed = false;
    int pointerId = -1;
    Vec2 position;
    Vec2 downPosition;
    Vec2 lastPosition;
    Vec2 delta;
    float downTime = 0.0f;
    float travel = 0.0f;
};

struct PublishedState {
    std::vector<Rect> regions;
    bool panelOpen = false;
    bool captureKey = false;
    bool textFocus = false;
    int menuKeybind = 0;
};

class InputRouter {
public:
    // ---- main thread -------------------------------------------------
    void SetInputScale(float scaleX, float scaleY);
    /** Returns true when the panel owns this touch; records the decision per pointer. */
    bool ShouldConsumeTouch(TouchAction action, int pointerId, float viewX, float viewY);
    void PushTouch(TouchAction action, int pointerId, float viewX, float viewY);
    void PushKey(int keyCode, unsigned int unicode, bool down);
    void PushText(std::string text);
    /** Returns true when the panel wants to keep this key away from the game. */
    bool ShouldConsumeKey(int keyCode, bool down);

    // ---- render thread -----------------------------------------------
    void BeginFrame(float deltaSeconds);
    void Publish(const PublishedState &state);

    [[nodiscard]] const Pointer &Primary() const { return mPointer; }
    [[nodiscard]] const std::vector<KeyEvent> &Keys() const { return mKeys; }
    [[nodiscard]] const std::vector<std::string> &Texts() const { return mTexts; }

    /** True when a menu toggle request is waiting (menu key, BACK or floating button). */
    [[nodiscard]] bool HasMenuRequest() const;
    /** Consumes the queued "menu keybind pressed" request. */
    bool TakeMenuRequest();
    /** True when a text field currently owns the keyboard. */
    [[nodiscard]] bool TextFocusPublished() const;

    void Clear();

private:
    void ProcessTouch(const TouchEvent &event);

    mutable std::mutex mMutex;
    PublishedState mPublished;
    std::map<int, bool> mConsumedPointers;
    std::deque<TouchEvent> mTouches;
    std::deque<KeyEvent> mKeyEvents;
    std::deque<std::string> mTextEvents;
    bool mMenuRequest = false;
    float mScaleX = 1.0f;
    float mScaleY = 1.0f;

    Pointer mPointer;
    std::vector<KeyEvent> mKeys;
    std::vector<std::string> mTexts;
};

} // namespace copper::panel
