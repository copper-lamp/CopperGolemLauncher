// Liquid-glass backdrop and glass piece renderer.
//
// The backdrop captures the frame the game just finished drawing, downsamples it
// twice and blurs both levels with a separable 9-tap gaussian. Glass pieces then
// sample the two levels with an SDF-driven refraction, dispersion and rim
// highlight. The pipeline mirrors `libs/DangoMusic`'s `GlassBackdrop` /
// `glass.frag`, ported from desktop GL to GLES 3.0.

#pragma once

#include <GLES3/gl3.h>

#include "PanelGl.h"
#include "PanelTypes.h"

namespace copper::panel {

struct GlassStyle {
    float radius = 0.0f;
    /** rgb = tint colour, a = tint strength. */
    Color tint{1.0f, 1.0f, 1.0f, 0.05f};
    float minLuma = 0.0f;
    /** Background luma ceiling so white text stays readable on bright scenes. */
    float maxLuma = 0.35f;
    float saturation = 1.35f;
    /** 0 = clear, 1 = frosted. */
    float frost = 0.6f;
    /** Edge refraction displacement in pixels. */
    float refraction = 14.0f;
    /** Lens bevel width in pixels. */
    float bevel = 16.0f;
    float dispersion = 0.25f;
    float highlight = 1.0f;
    /** Fill used when no backdrop is available. */
    Color fallback{0.11f, 0.11f, 0.13f, 0.88f};
};

class GlassBackdrop {
public:
    bool Ensure(int width, int height);
    void Destroy();
    /** Copies the current READ framebuffer and rebuilds both blur levels. */
    bool Capture(int width, int height);
    void Invalidate();

    [[nodiscard]] bool Ready() const { return mReady; }
    [[nodiscard]] float Luminance() const { return mReady ? mLuminance : -1.0f; }
    [[nodiscard]] GLuint SharpTexture() const { return mHalf.texture; }
    [[nodiscard]] GLuint SoftTexture() const { return mSoftA.texture; }
    [[nodiscard]] GLuint FrostTexture() const { return mFrostA.texture; }

private:
    struct Target {
        GLuint framebuffer = 0;
        GLuint texture = 0;
        int width = 0;
        int height = 0;

        bool Ensure(int w, int h);
        void Destroy();
    };

    void SampleLuminance();
    void Blit(GLuint source, Target &target);
    void Blur(Target &a, Target &b, float spread, int iterations);

    GLuint mCaptureTexture = 0;
    int mWidth = 0;
    int mHeight = 0;
    bool mReady = false;
    Target mLumaTarget;
    GLuint mLumaBuffer = 0;
    GLsync mLumaFence = nullptr;
    float mLuminance = -1.0f;
    unsigned mLumaFrame = 0;
    Target mHalf;
    Target mSoftA;
    Target mSoftB;
    Target mFrostA;
    Target mFrostB;
    GLuint mBlitProgram = 0;
    GLuint mBlurProgram = 0;
    FullscreenQuad mQuad;
};

class GlassRenderer {
public:
    bool Ensure();
    void Destroy();

    void Draw(const Rect &bounds, const GlassStyle &style, float opacity, const GlassBackdrop &backdrop, int screenWidth,
              int screenHeight);

private:
    GLuint mProgram = 0;
    GLuint mVertexArray = 0;
    GLuint mBuffer = 0;
    GLint mScreenSize = -1;
    GLint mBounds = -1;
    GLint mRadius = -1;
    GLint mSharp = -1;
    GLint mSoft = -1;
    GLint mFrost = -1;
    GLint mFrostMix = -1;
    GLint mTint = -1;
    GLint mMinLuma = -1;
    GLint mMaxLuma = -1;
    GLint mSaturation = -1;
    GLint mRefraction = -1;
    GLint mBevel = -1;
    GLint mDispersion = -1;
    GLint mHighlight = -1;
    GLint mOpacity = -1;
};

} // namespace copper::panel
