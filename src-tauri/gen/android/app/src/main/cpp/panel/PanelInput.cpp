// Input routing implementation.

#include "PanelInput.h"

#include <android/keycodes.h>

#include <cmath>

namespace copper::panel {

namespace {

constexpr float kDragThreshold = 10.0f;
constexpr float kLongPressSeconds = 0.45f;

} // namespace

void InputRouter::SetInputScale(float scaleX, float scaleY) {
    std::lock_guard<std::mutex> lock(mMutex);
    mScaleX = scaleX > 0.0f ? scaleX : 1.0f;
    mScaleY = scaleY > 0.0f ? scaleY : 1.0f;
}

bool InputRouter::ShouldConsumeTouch(TouchAction action, int pointerId, float viewX, float viewY) {
    std::lock_guard<std::mutex> lock(mMutex);
    if (IsDownAction(action)) {
        const float x = viewX * mScaleX;
        const float y = viewY * mScaleY;
        bool hit = false;
        for (const Rect &region : mPublished.regions) {
            if (region.Contains(x, y)) {
                hit = true;
                break;
            }
        }
        mConsumedPointers[pointerId] = hit;
        return hit;
    }
    const auto consumed = mConsumedPointers.find(pointerId);
    if (consumed == mConsumedPointers.end()) {
        return false;
    }
    const bool result = consumed->second;
    if (IsUpAction(action)) {
        mConsumedPointers.erase(consumed);
    }
    return result;
}

void InputRouter::PushTouch(TouchAction action, int pointerId, float viewX, float viewY) {
    std::lock_guard<std::mutex> lock(mMutex);
    TouchEvent event;
    event.action = action;
    event.pointerId = pointerId;
    event.position = Vec2{viewX * mScaleX, viewY * mScaleY};
    mTouches.push_back(event);
    if (mTouches.size() > 512) {
        mTouches.pop_front();
    }
}

void InputRouter::PushKey(int keyCode, unsigned int unicode, bool down) {
    std::lock_guard<std::mutex> lock(mMutex);
    KeyEvent event;
    event.keyCode = keyCode;
    event.unicode = unicode;
    event.down = down;
    mKeyEvents.push_back(event);
    if (mKeyEvents.size() > 256) {
        mKeyEvents.pop_front();
    }
}

void InputRouter::PushText(std::string text) {
    std::lock_guard<std::mutex> lock(mMutex);
    mTextEvents.push_back(std::move(text));
    if (mTextEvents.size() > 256) {
        mTextEvents.pop_front();
    }
}

bool InputRouter::ShouldConsumeKey(int keyCode, bool down) {
    std::lock_guard<std::mutex> lock(mMutex);
    if (mPublished.captureKey) {
        return true;
    }
    if (mPublished.textFocus) {
        // A focused text field owns navigation and editing keys.
        switch (keyCode) {
        case AKEYCODE_DEL:
        case AKEYCODE_FORWARD_DEL:
        case AKEYCODE_ENTER:
        case AKEYCODE_NUMPAD_ENTER:
        case AKEYCODE_TAB:
        case AKEYCODE_DPAD_LEFT:
        case AKEYCODE_DPAD_RIGHT:
        case AKEYCODE_DPAD_UP:
        case AKEYCODE_DPAD_DOWN:
        case AKEYCODE_MOVE_HOME:
        case AKEYCODE_MOVE_END:
        case AKEYCODE_ESCAPE:
            return true;
        default:
            break;
        }
    }
    if (mPublished.menuKeybind != 0 && keyCode == mPublished.menuKeybind) {
        if (down) {
            mMenuRequest = true;
        }
        return true;
    }
    if (mPublished.panelOpen && keyCode == AKEYCODE_BACK) {
        if (down) {
            mMenuRequest = true;
        }
        // Swallow the matching key-up as well so the game never sees an orphan.
        return true;
    }
    return false;
}

void InputRouter::BeginFrame(float deltaSeconds) {
    std::deque<TouchEvent> touches;
    std::deque<KeyEvent> keys;
    std::deque<std::string> texts;
    {
        std::lock_guard<std::mutex> lock(mMutex);
        touches.swap(mTouches);
        keys.swap(mKeyEvents);
        texts.swap(mTextEvents);
    }

    mPointer.pressed = false;
    mPointer.released = false;
    mPointer.cancelled = false;
    mPointer.moved = false;
    mPointer.delta = Vec2{};
    mKeys.assign(keys.begin(), keys.end());
    mTexts.assign(texts.begin(), texts.end());

    for (const TouchEvent &event : touches) {
        ProcessTouch(event);
    }

    if (mPointer.down) {
        mPointer.downTime += deltaSeconds;
        if (!mPointer.longPressed && !mPointer.dragging && mPointer.downTime >= kLongPressSeconds) {
            mPointer.longPressed = true;
        }
    }
}

void InputRouter::ProcessTouch(const TouchEvent &event) {
    if (IsDownAction(event.action)) {
        if (!mPointer.down && mPointer.pointerId < 0) {
            mPointer.down = true;
            mPointer.pressed = true;
            mPointer.pointerId = event.pointerId;
            mPointer.position = event.position;
            mPointer.downPosition = event.position;
            mPointer.lastPosition = event.position;
            mPointer.delta = Vec2{};
            mPointer.downTime = 0.0f;
            mPointer.travel = 0.0f;
            mPointer.dragging = false;
            mPointer.longPressed = false;
        }
        return;
    }

    if (event.action == TouchAction::Move) {
        if (mPointer.down && event.pointerId == mPointer.pointerId) {
            mPointer.lastPosition = mPointer.position;
            mPointer.position = event.position;
            mPointer.delta = mPointer.position - mPointer.lastPosition;
            mPointer.moved = true;
            const float step = Length(mPointer.delta);
            mPointer.travel += step;
            if (!mPointer.dragging && mPointer.travel > kDragThreshold) {
                mPointer.dragging = true;
            }
        }
        return;
    }

    if (IsUpAction(event.action)) {
        if (mPointer.down && event.pointerId == mPointer.pointerId) {
            mPointer.lastPosition = mPointer.position;
            mPointer.position = event.position;
            mPointer.down = false;
            mPointer.cancelled = event.action == TouchAction::Cancel;
            mPointer.released = !mPointer.cancelled;
            mPointer.pointerId = -1;
        }
    }
}

void InputRouter::Publish(const PublishedState &state) {
    std::lock_guard<std::mutex> lock(mMutex);
    mPublished = state;
}

bool InputRouter::HasMenuRequest() const {
    std::lock_guard<std::mutex> lock(mMutex);
    return mMenuRequest;
}

bool InputRouter::TakeMenuRequest() {
    std::lock_guard<std::mutex> lock(mMutex);
    const bool result = mMenuRequest;
    mMenuRequest = false;
    return result;
}

bool InputRouter::TextFocusPublished() const {
    std::lock_guard<std::mutex> lock(mMutex);
    return mPublished.textFocus;
}

void InputRouter::Clear() {
    std::lock_guard<std::mutex> lock(mMutex);
    mTouches.clear();
    mKeyEvents.clear();
    mTextEvents.clear();
    mConsumedPointers.clear();
    mMenuRequest = false;
    mPointer = Pointer{};
    mKeys.clear();
    mTexts.clear();
}

} // namespace copper::panel
