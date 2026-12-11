// Spring animation primitives.
//
// Every panel transition goes through a spring so motion stays continuous when
// the frame rate drops. The integrator uses fixed 1/240 s sub-steps and snaps to
// the target once the remaining error is invisible, so a settled spring costs
// nothing while it is drawn.

#pragma once

#include <cmath>
#include <cstdint>

namespace copper::panel {

struct SpringPreset {
    float stiffness = 170.0f;
    float damping = 22.0f;
};

namespace springs {

// Panel open / close: a touch of overshoot reads as "physical".
inline constexpr SpringPreset kPanel{170.0f, 22.0f};
// Section / tab switches.
inline constexpr SpringPreset kSection{260.0f, 32.0f};
// Press feedback (scale about the center).
inline constexpr SpringPreset kPress{520.0f, 40.0f};
// Toggle knob travel and track colour.
inline constexpr SpringPreset kToggle{380.0f, 30.0f};
// Slider thumbs and value labels.
inline constexpr SpringPreset kSlider{600.0f, 48.0f};
// Favourite star: deliberately bouncy.
inline constexpr SpringPreset kFavorite{300.0f, 20.0f};
// Notification entry / exit.
inline constexpr SpringPreset kNotificationIn{240.0f, 26.0f};
inline constexpr SpringPreset kNotificationOut{320.0f, 36.0f};
// Floating button release.
inline constexpr SpringPreset kFloating{220.0f, 24.0f};
// HUD element snap-back.
inline constexpr SpringPreset kHudSnap{420.0f, 38.0f};
// Generic colour / opacity fade.
inline constexpr SpringPreset kFade{280.0f, 34.0f};
// Popup scale.
inline constexpr SpringPreset kPopup{300.0f, 28.0f};

} // namespace springs

class Spring {
public:
    Spring() = default;
    explicit Spring(const SpringPreset &preset, float initial = 0.0f)
        : mStiffness(preset.stiffness), mDamping(preset.damping), mValue(initial) {}

    void Configure(const SpringPreset &preset) {
        mStiffness = preset.stiffness;
        mDamping = preset.damping;
    }

    [[nodiscard]] float Value() const { return mValue; }
    [[nodiscard]] float Velocity() const { return mVelocity; }
    [[nodiscard]] bool Settled() const { return mSettled; }

    void Snap(float target) {
        mValue = target;
        mVelocity = 0.0f;
        mSettled = true;
    }

    /** Advances by [deltaSeconds] using fixed 1/240 s sub-steps. */
    void Step(float target, float deltaSeconds) {
        if (mSettled && std::fabs(target - mValue) < 0.0005f) {
            return;
        }
        mSettled = false;
        float remaining = deltaSeconds;
        while (remaining > 0.0f) {
            const float step = remaining > kSubStep ? kSubStep : remaining;
            mVelocity += ((target - mValue) * mStiffness - mVelocity * mDamping) * step;
            mValue += mVelocity * step;
            remaining -= step;
        }
        if (std::fabs(target - mValue) < 0.0005f && std::fabs(mVelocity) < 0.001f) {
            mValue = target;
            mVelocity = 0.0f;
            mSettled = true;
        }
    }

    /**
     * Self-timed variant: the first call, or a call after a long gap, jumps
     * straight to the target so a re-opened panel never replays stale motion.
     */
    float Tick(float target, std::int64_t nowNanos) {
        if (mLastNanos == 0) {
            Snap(target);
            mLastNanos = nowNanos;
            return mValue;
        }
        const float delta = static_cast<float>(static_cast<double>(nowNanos - mLastNanos) / 1.0e9);
        mLastNanos = nowNanos;
        if (delta > 0.25f || delta < 0.0f) {
            Snap(target);
            return mValue;
        }
        Step(target, delta);
        return mValue;
    }

    void ResetTiming() { mLastNanos = 0; }

private:
    static constexpr float kSubStep = 1.0f / 240.0f;

    float mStiffness = 170.0f;
    float mDamping = 22.0f;
    float mValue = 0.0f;
    float mVelocity = 0.0f;
    std::int64_t mLastNanos = 0;
    bool mSettled = true;
};

} // namespace copper::panel
