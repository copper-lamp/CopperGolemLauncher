// Liquid-glass backdrop and glass piece renderer implementation.

#include "PanelGlass.h"

#include <algorithm>

#include "PanelLog.h"
#include "PanelShaders.h"

namespace copper::panel {

namespace {

GLuint CreateColorTexture(int width, int height) {
    GLuint texture = 0;
    glGenTextures(1, &texture);
    if (texture == 0) {
        return 0;
    }
    glBindTexture(GL_TEXTURE_2D, texture);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
    glPixelStorei(GL_UNPACK_ALIGNMENT, 1);
    glTexImage2D(GL_TEXTURE_2D, 0, GL_RGBA8, width, height, 0, GL_RGBA, GL_UNSIGNED_BYTE, nullptr);
    if (glGetError() != GL_NO_ERROR) {
        glDeleteTextures(1, &texture);
        return 0;
    }
    return texture;
}

} // namespace

bool GlassBackdrop::Target::Ensure(int w, int h) {
    const int targetWidth = std::max(1, w);
    const int targetHeight = std::max(1, h);
    if (framebuffer != 0 && width == targetWidth && height == targetHeight) {
        return true;
    }
    Destroy();
    width = targetWidth;
    height = targetHeight;
    texture = CreateColorTexture(width, height);
    if (texture == 0) {
        return false;
    }
    glGenFramebuffers(1, &framebuffer);
    if (framebuffer == 0) {
        glDeleteTextures(1, &texture);
        texture = 0;
        return false;
    }
    glBindFramebuffer(GL_FRAMEBUFFER, framebuffer);
    glFramebufferTexture2D(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, texture, 0);
    const GLenum status = glCheckFramebufferStatus(GL_FRAMEBUFFER);
    glBindFramebuffer(GL_FRAMEBUFFER, 0);
    if (status != GL_FRAMEBUFFER_COMPLETE) {
        log::Error("glass target incomplete: 0x%x", static_cast<unsigned>(status));
        Destroy();
        return false;
    }
    return true;
}

void GlassBackdrop::Target::Destroy() {
    if (framebuffer != 0) {
        glDeleteFramebuffers(1, &framebuffer);
        framebuffer = 0;
    }
    if (texture != 0) {
        glDeleteTextures(1, &texture);
        texture = 0;
    }
    width = 0;
    height = 0;
}

bool GlassBackdrop::Ensure(int width, int height) {
    if (width <= 0 || height <= 0) {
        return false;
    }
    if (mBlitProgram == 0) {
        mBlitProgram = CompileProgram(shaders::kFullscreenVertex, shaders::kBlitFragment, "glass-blit");
        mBlurProgram = CompileProgram(shaders::kFullscreenVertex, shaders::kBlurFragment, "glass-blur");
        if (mBlitProgram == 0 || mBlurProgram == 0) {
            Destroy();
            return false;
        }
    }
    mQuad.Ensure();

    if (mCaptureTexture != 0 && mWidth == width && mHeight == height && mFrostB.framebuffer != 0) {
        return true;
    }
    mWidth = width;
    mHeight = height;
    if (mCaptureTexture != 0) {
        glDeleteTextures(1, &mCaptureTexture);
        mCaptureTexture = 0;
    }
    mCaptureTexture = CreateColorTexture(width, height);
    if (mCaptureTexture == 0) {
        return false;
    }
    const bool ok = mHalf.Ensure(width / 2, height / 2) && mSoftA.Ensure(width / 4, height / 4) &&
                    mSoftB.Ensure(width / 4, height / 4) && mFrostA.Ensure(width / 8, height / 8) &&
                    mFrostB.Ensure(width / 8, height / 8);
    if (!ok) {
        return false;
    }
    mReady = false;
    return true;
}

void GlassBackdrop::Destroy() {
    if (mLumaFence) glDeleteSync(mLumaFence);
    if (mLumaBuffer) glDeleteBuffers(1, &mLumaBuffer);
    mLumaFence = nullptr;
    mLumaBuffer = 0;
    mLumaTarget.Destroy();
    mLuminance = -1.0f;
    mLumaFrame = 0;
    mHalf.Destroy();
    mSoftA.Destroy();
    mSoftB.Destroy();
    mFrostA.Destroy();
    mFrostB.Destroy();
    if (mCaptureTexture != 0) {
        glDeleteTextures(1, &mCaptureTexture);
        mCaptureTexture = 0;
    }
    if (mBlitProgram != 0) {
        glDeleteProgram(mBlitProgram);
        mBlitProgram = 0;
    }
    if (mBlurProgram != 0) {
        glDeleteProgram(mBlurProgram);
        mBlurProgram = 0;
    }
    mQuad.Destroy();
    mWidth = 0;
    mHeight = 0;
    mReady = false;
}

void GlassBackdrop::Invalidate() {
    mReady = false;
    if (mLumaFence) glDeleteSync(mLumaFence);
    mLumaFence = nullptr;
    mLuminance = -1.0f;
    mLumaFrame = 0;
}

void GlassBackdrop::SampleLuminance() {
    constexpr int side = 8;
    constexpr int bytes = side * side * 4;
    ++mLumaFrame;
    if (mLumaFence) {
        const GLenum status = glClientWaitSync(mLumaFence, 0, 0);
        if (status == GL_TIMEOUT_EXPIRED) return;
        glDeleteSync(mLumaFence);
        mLumaFence = nullptr;
        if (status == GL_ALREADY_SIGNALED || status == GL_CONDITION_SATISFIED) {
            glBindBuffer(GL_PIXEL_PACK_BUFFER, mLumaBuffer);
            const auto *pixels = static_cast<const GLubyte *>(
                glMapBufferRange(GL_PIXEL_PACK_BUFFER, 0, bytes, GL_MAP_READ_BIT));
            if (pixels) {
                float total = 0.0f;
                for (int i = 0; i < bytes; i += 4) {
                    total += 0.2126f * pixels[i] + 0.7152f * pixels[i + 1] + 0.0722f * pixels[i + 2];
                }
                if (glUnmapBuffer(GL_PIXEL_PACK_BUFFER) == GL_TRUE) {
                    const float sample = total / (side * side * 255.0f);
                    mLuminance = mLuminance < 0.0f ? sample : mLuminance * 0.55f + sample * 0.45f;
                }
            }
        }
    }
    if ((mLumaFrame - 1) % 8 != 0 || !mLumaTarget.Ensure(side, side)) return;
    if (!mLumaBuffer) {
        glGenBuffers(1, &mLumaBuffer);
        if (!mLumaBuffer) return;
        glBindBuffer(GL_PIXEL_PACK_BUFFER, mLumaBuffer);
        glBufferData(GL_PIXEL_PACK_BUFFER, bytes, nullptr, GL_STREAM_READ);
    } else {
        glBindBuffer(GL_PIXEL_PACK_BUFFER, mLumaBuffer);
    }
    Blit(mFrostA.texture, mLumaTarget);
    glBindFramebuffer(GL_READ_FRAMEBUFFER, mLumaTarget.framebuffer);
    glPixelStorei(GL_PACK_ALIGNMENT, 1);
    glPixelStorei(GL_PACK_ROW_LENGTH, 0);
    glPixelStorei(GL_PACK_SKIP_PIXELS, 0);
    glPixelStorei(GL_PACK_SKIP_ROWS, 0);
    glReadPixels(0, 0, side, side, GL_RGBA, GL_UNSIGNED_BYTE, nullptr);
    mLumaFence = glFenceSync(GL_SYNC_GPU_COMMANDS_COMPLETE, 0);
}

void GlassBackdrop::Blit(GLuint source, Target &target) {
    glBindFramebuffer(GL_FRAMEBUFFER, target.framebuffer);
    glViewport(0, 0, target.width, target.height);
    glUseProgram(mBlitProgram);
    glActiveTexture(GL_TEXTURE0);
    glBindTexture(GL_TEXTURE_2D, source);
    glUniform1i(glGetUniformLocation(mBlitProgram, "u_Texture"), 0);
    mQuad.Draw();
}

void GlassBackdrop::Blur(Target &a, Target &b, float spread, int iterations) {
    glUseProgram(mBlurProgram);
    const GLint textureLocation = glGetUniformLocation(mBlurProgram, "u_Texture");
    const GLint directionLocation = glGetUniformLocation(mBlurProgram, "u_Direction");
    glUniform1i(textureLocation, 0);
    glActiveTexture(GL_TEXTURE0);
    for (int iteration = 0; iteration < iterations; ++iteration) {
        glBindFramebuffer(GL_FRAMEBUFFER, b.framebuffer);
        glViewport(0, 0, b.width, b.height);
        glBindTexture(GL_TEXTURE_2D, a.texture);
        glUniform2f(directionLocation, spread / static_cast<float>(a.width), 0.0f);
        mQuad.Draw();

        glBindFramebuffer(GL_FRAMEBUFFER, a.framebuffer);
        glViewport(0, 0, a.width, a.height);
        glBindTexture(GL_TEXTURE_2D, b.texture);
        glUniform2f(directionLocation, 0.0f, spread / static_cast<float>(b.height));
        mQuad.Draw();
    }
}

bool GlassBackdrop::Capture(int width, int height) {
    if (!Ensure(width, height)) {
        return false;
    }
    // Ensure can bind the blur targets while allocating them. Read the EGL back buffer.
    glBindFramebuffer(GL_READ_FRAMEBUFFER, 0);
    glActiveTexture(GL_TEXTURE0);
    glBindTexture(GL_TEXTURE_2D, mCaptureTexture);
    glCopyTexSubImage2D(GL_TEXTURE_2D, 0, 0, 0, 0, 0, width, height);
    if (glGetError() != GL_NO_ERROR) {
        mReady = false;
        return false;
    }

    glDisable(GL_BLEND);
    glDisable(GL_DEPTH_TEST);
    glDisable(GL_SCISSOR_TEST);
    glDisable(GL_CULL_FACE);
    glDisable(GL_STENCIL_TEST);
    glColorMask(GL_TRUE, GL_TRUE, GL_TRUE, GL_TRUE);

    Blit(mCaptureTexture, mHalf);
    Blit(mHalf.texture, mSoftA);
    Blur(mSoftA, mSoftB, 1.0f, 2);
    Blit(mSoftA.texture, mFrostA);
    Blur(mFrostA, mFrostB, 1.6f, 3);

    SampleLuminance();
    mReady = true;
    return true;
}

bool GlassRenderer::Ensure() {
    if (mProgram != 0) {
        return true;
    }
    mProgram = CompileProgram(shaders::kGlassVertex, shaders::kGlassFragment, "glass");
    if (mProgram == 0) {
        return false;
    }
    mScreenSize = glGetUniformLocation(mProgram, "u_ScreenSize");
    mBounds = glGetUniformLocation(mProgram, "u_Bounds");
    mRadius = glGetUniformLocation(mProgram, "u_Radius");
    mSharp = glGetUniformLocation(mProgram, "u_Sharp");
    mSoft = glGetUniformLocation(mProgram, "u_Soft");
    mFrost = glGetUniformLocation(mProgram, "u_Frost");
    mFrostMix = glGetUniformLocation(mProgram, "u_FrostMix");
    mTint = glGetUniformLocation(mProgram, "u_Tint");
    mMinLuma = glGetUniformLocation(mProgram, "u_MinLuma");
    mMaxLuma = glGetUniformLocation(mProgram, "u_MaxLuma");
    mSaturation = glGetUniformLocation(mProgram, "u_Saturation");
    mRefraction = glGetUniformLocation(mProgram, "u_Refraction");
    mBevel = glGetUniformLocation(mProgram, "u_Bevel");
    mDispersion = glGetUniformLocation(mProgram, "u_Dispersion");
    mHighlight = glGetUniformLocation(mProgram, "u_Highlight");
    mOpacity = glGetUniformLocation(mProgram, "u_Opacity");

    glGenVertexArrays(1, &mVertexArray);
    glGenBuffers(1, &mBuffer);
    glBindVertexArray(mVertexArray);
    glBindBuffer(GL_ARRAY_BUFFER, mBuffer);
    glBufferData(GL_ARRAY_BUFFER, sizeof(float) * 12, nullptr, GL_DYNAMIC_DRAW);
    glEnableVertexAttribArray(0);
    glVertexAttribPointer(0, 2, GL_FLOAT, GL_FALSE, 2 * sizeof(float), nullptr);
    glBindVertexArray(0);
    return true;
}

void GlassRenderer::Destroy() {
    if (mBuffer != 0) {
        glDeleteBuffers(1, &mBuffer);
        mBuffer = 0;
    }
    if (mVertexArray != 0) {
        glDeleteVertexArrays(1, &mVertexArray);
        mVertexArray = 0;
    }
    if (mProgram != 0) {
        glDeleteProgram(mProgram);
        mProgram = 0;
    }
}

void GlassRenderer::Draw(const Rect &bounds, const GlassStyle &style, float opacity, const GlassBackdrop &backdrop,
                         int screenWidth, int screenHeight) {
    if (mProgram == 0 || !backdrop.Ready() || bounds.w <= 0.0f || bounds.h <= 0.0f) {
        return;
    }
    const float x1 = bounds.x - 1.0f;
    const float y1 = bounds.y - 1.0f;
    const float x2 = bounds.x + bounds.w + 1.0f;
    const float y2 = bounds.y + bounds.h + 1.0f;
    const float vertices[12] = {x1, y1, x1, y2, x2, y2, x1, y1, x2, y2, x2, y1};

    glUseProgram(mProgram);
    glBindVertexArray(mVertexArray);
    glBindBuffer(GL_ARRAY_BUFFER, mBuffer);
    glBufferSubData(GL_ARRAY_BUFFER, 0, sizeof(vertices), vertices);

    glUniform2f(mScreenSize, static_cast<float>(screenWidth), static_cast<float>(screenHeight));
    glUniform4f(mBounds, bounds.x, bounds.y, bounds.w, bounds.h);
    glUniform1f(mRadius, style.radius);
    glUniform1f(mFrostMix, style.frost);
    glUniform4f(mTint, style.tint.r, style.tint.g, style.tint.b, style.tint.a);
    glUniform1f(mMinLuma, style.minLuma);
    glUniform1f(mMaxLuma, style.maxLuma);
    glUniform1f(mSaturation, style.saturation);
    glUniform1f(mRefraction, style.refraction);
    glUniform1f(mBevel, style.bevel);
    glUniform1f(mDispersion, style.dispersion);
    glUniform1f(mHighlight, style.highlight);
    glUniform1f(mOpacity, opacity);
    glUniform1i(mSharp, 2);
    glUniform1i(mSoft, 0);
    glActiveTexture(GL_TEXTURE2);
    glBindTexture(GL_TEXTURE_2D, backdrop.SharpTexture());
    glUniform1i(mFrost, 1);

    glActiveTexture(GL_TEXTURE1);
    glBindTexture(GL_TEXTURE_2D, backdrop.FrostTexture());
    glActiveTexture(GL_TEXTURE0);
    glBindTexture(GL_TEXTURE_2D, backdrop.SoftTexture());

    glDrawArrays(GL_TRIANGLES, 0, 6);

    glActiveTexture(GL_TEXTURE1);
    glBindTexture(GL_TEXTURE_2D, 0);
    glActiveTexture(GL_TEXTURE0);
}

} // namespace copper::panel
