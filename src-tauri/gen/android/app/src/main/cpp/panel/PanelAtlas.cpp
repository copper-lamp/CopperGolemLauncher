// Glyph / icon atlas and mod image store implementation.

#include "PanelAtlas.h"

#include <algorithm>
#include <cmath>
#include <cstring>

#include "PanelLog.h"
#include "PanelTypes.h"
#include "pl/runtime/ModMenuBridge.h"

namespace copper::panel {

namespace {

constexpr std::size_t kMaxCachedAdvances = 4096;

} // namespace

bool AlphaAtlas::Ensure(int size) {
    if (mTexture != 0 && mSize == size) {
        return true;
    }
    Destroy();
    mSize = size;
    glGenTextures(1, &mTexture);
    if (mTexture == 0) {
        log::Error("atlas texture allocation failed");
        return false;
    }
    glBindTexture(GL_TEXTURE_2D, mTexture);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
    glPixelStorei(GL_UNPACK_ALIGNMENT, 1);
    glTexImage2D(GL_TEXTURE_2D, 0, GL_R8, mSize, mSize, 0, GL_RED, GL_UNSIGNED_BYTE, nullptr);
    if (glGetError() != GL_NO_ERROR) {
        log::Error("atlas texture upload failed");
        glDeleteTextures(1, &mTexture);
        mTexture = 0;
        return false;
    }
    mCursorX = 0;
    mCursorY = 0;
    mShelfHeight = 0;
    mReady = true;
    return true;
}

void AlphaAtlas::Destroy() {
    if (mTexture != 0) {
        glDeleteTextures(1, &mTexture);
        mTexture = 0;
    }
    mReady = false;
    Invalidate();
}

void AlphaAtlas::Invalidate() {
    mText.clear();
    mMeasures.clear();
    mMeasureCount = 0;
    mMetrics.clear();
    mIcons.clear();
    mResetPending = false;
    mCursorX = 0;
    mCursorY = 0;
    mShelfHeight = 0;
}

void AlphaAtlas::BeginFrame(int rasterBudget) {
    mBudget = rasterBudget;
    if (mResetPending) Reset();
}

bool AlphaAtlas::Allocate(int width, int height, int *outX, int *outY) {
    if (width <= 0 || height <= 0 || width > mSize || height > mSize) {
        return false;
    }
    if (mCursorX + width > mSize) {
        mCursorX = 0;
        mCursorY += mShelfHeight;
        mShelfHeight = 0;
    }
    if (mCursorY + height > mSize) {
        mResetPending = true;
        return false;
    }
    *outX = mCursorX;
    *outY = mCursorY;
    mCursorX += width;
    mShelfHeight = std::max(mShelfHeight, height);
    return true;
}

bool AlphaAtlas::Upload(int x, int y, int width, int height, const std::uint8_t *alpha) {
    if (mTexture == 0) {
        return false;
    }
    glBindTexture(GL_TEXTURE_2D, mTexture);
    glPixelStorei(GL_UNPACK_ALIGNMENT, 1);
    glTexSubImage2D(GL_TEXTURE_2D, 0, x, y, width, height, GL_RED, GL_UNSIGNED_BYTE, alpha);
    return glGetError() == GL_NO_ERROR;
}

void AlphaAtlas::Reset() {
    mText.clear();
    mIcons.clear();
    mResetPending = false;
    mCursorX = 0;
    mCursorY = 0;
    mShelfHeight = 0;
    ++mResets;
    // The live strings have to come back quickly, so lift the budget for this frame.
    mBudget += 96;
}

void AlphaAtlas::CacheAdvance(const SizeKey &key, std::string_view text, float advance) {
    // Measurements outlive texture resets; bound them for dynamic HUD text.
    if (mMeasureCount >= kMaxCachedAdvances) {
        mMeasures.clear();
        mMeasureCount = 0;
    }
    if (mMeasures[key].emplace(std::string(text), advance).second) ++mMeasureCount;
}

const TextMetrics *AlphaAtlas::Metrics(int fontHandle, float sizePx) {
    if (!std::isfinite(sizePx) || sizePx <= 0.0f) return nullptr;
    const SizeKey key{fontHandle, sizePx};
    const auto cached = mMetrics.find(key);
    if (cached != mMetrics.end()) {
        return &cached->second;
    }
    TextMetrics metrics;
    if (!Jni::FontMetrics(fontHandle, sizePx, &metrics)) {
        return nullptr;
    }
    auto inserted = mMetrics.emplace(key, metrics);
    return &inserted.first->second;
}

float AlphaAtlas::MeasureText(int fontHandle, float sizePx, std::string_view text) {
    if (text.empty() || !std::isfinite(sizePx) || sizePx <= 0.0f) return 0.0f;
    const SizeKey key{fontHandle, sizePx};
    const auto bucket = mMeasures.find(key);
    if (bucket != mMeasures.end()) {
        const auto cached = bucket->second.find(text);
        if (cached != bucket->second.end()) return cached->second;
    }
    float advance = 0.0f;
    if (!Jni::MeasureText(fontHandle, sizePx, text, &advance)) {
        // Do not cache an estimate after a transient JNI failure.
        return static_cast<float>(text.size()) * sizePx * 0.55f;
    }
    CacheAdvance(key, text, advance);
    return advance;
}

const AtlasEntry *AlphaAtlas::Text(int fontHandle, float sizePx, std::string_view text) {
    if (text.empty() || !mReady || !std::isfinite(sizePx) || sizePx <= 0.0f) {
        return nullptr;
    }
    const SizeKey key{fontHandle, sizePx};
    auto &bucket = mText[key];
    const auto cached = bucket.find(text);
    if (cached != bucket.end()) {
        return &cached->second;
    }
    if (mBudget <= 0 || mResetPending) {
        return nullptr;
    }
    --mBudget;

    int width = 0;
    int height = 0;
    TextMetrics metrics;
    if (!Jni::RasterizeText(fontHandle, sizePx, text, &mScratch, &width, &height, &metrics)) {
        return nullptr;
    }
    if (width <= 0 || height <= 0) {
        return nullptr;
    }

    int x = 0;
    int y = 0;
    if (!Allocate(width, height, &x, &y)) return nullptr;
    if (!Upload(x, y, width, height, mScratch.data())) {
        return nullptr;
    }

    AtlasEntry entry;
    const float size = static_cast<float>(mSize);
    // Text bitmaps include transparent padding, so map texel edges to the quad
    // edges for exact 1:1 sampling when the destination is pixel-aligned.
    entry.u0 = static_cast<float>(x) / size;
    entry.v0 = static_cast<float>(y) / size;
    entry.u1 = static_cast<float>(x + width) / size;
    entry.v1 = static_cast<float>(y + height) / size;
    entry.width = width;
    entry.height = height;
    entry.advance = metrics.advance;
    entry.ascent = metrics.ascent;
    entry.descent = metrics.descent;
    entry.pad = Jni::kTextPadding;

    CacheAdvance(key, text, metrics.advance);
    return &bucket.emplace(std::string(text), entry).first->second;
}

const AtlasEntry *AlphaAtlas::IconGlyph(Icon icon, float sizePx) {
    if (!mReady) {
        return nullptr;
    }
    const int size = std::max(4, static_cast<int>(sizePx + 0.5f));
    const std::uint64_t key = (static_cast<std::uint64_t>(static_cast<int>(icon)) << 32) | static_cast<std::uint32_t>(size);
    const auto cached = mIcons.find(key);
    if (cached != mIcons.end()) {
        return &cached->second;
    }

    if (mResetPending) return nullptr;

    const char *svg = IconSvg(icon);
    std::vector<unsigned char> png;
    if (!pl::runtime::RenderSvgBytesToPng(reinterpret_cast<const unsigned char *>(svg), std::strlen(svg), size, size,
                                          png)) {
        return nullptr;
    }
    std::vector<std::uint8_t> rgba;
    int width = 0;
    int height = 0;
    if (!Jni::DecodeImage(png.data(), png.size(), &rgba, &width, &height) || width <= 0 || height <= 0) {
        return nullptr;
    }
    mScratch.resize(static_cast<std::size_t>(width) * static_cast<std::size_t>(height));
    for (std::size_t index = 0; index < mScratch.size(); ++index) {
        mScratch[index] = rgba[index * 4 + 3];
    }

    int x = 0;
    int y = 0;
    if (!Allocate(width, height, &x, &y)) return nullptr;
    if (!Upload(x, y, width, height, mScratch.data())) {
        return nullptr;
    }

    AtlasEntry entry;
    const float atlasSize = static_cast<float>(mSize);
    entry.u0 = (static_cast<float>(x) + 0.5f) / atlasSize;
    entry.v0 = (static_cast<float>(y) + 0.5f) / atlasSize;
    entry.u1 = (static_cast<float>(x + width) - 0.5f) / atlasSize;
    entry.v1 = (static_cast<float>(y + height) - 0.5f) / atlasSize;
    entry.width = width;
    entry.height = height;
    entry.advance = static_cast<float>(width);
    entry.pad = 0.0f;

    auto inserted = mIcons.emplace(key, entry);
    return &inserted.first->second;
}

void ImageStore::Destroy() {
    for (auto &entry : mImages) {
        if (entry.second.texture != 0) {
            glDeleteTextures(1, &entry.second.texture);
        }
    }
    mImages.clear();
}

void ImageStore::Invalidate() { mImages.clear(); }

void ImageStore::Remove(const std::string &key) {
    const auto found = mImages.find(key);
    if (found == mImages.end()) return;
    if (found->second.texture != 0) glDeleteTextures(1, &found->second.texture);
    mImages.erase(found);
}

GLuint ImageStore::Create(int width, int height, const std::uint8_t *rgba) {
    if (width <= 0 || height <= 0 || rgba == nullptr) {
        return 0;
    }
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
    glTexImage2D(GL_TEXTURE_2D, 0, GL_RGBA8, width, height, 0, GL_RGBA, GL_UNSIGNED_BYTE, rgba);
    if (glGetError() != GL_NO_ERROR) {
        glDeleteTextures(1, &texture);
        return 0;
    }
    return texture;
}

GLuint ImageStore::FromRgba(const std::string &key, const std::uint8_t *rgba, int width, int height) {
    if (key.empty() || rgba == nullptr || width <= 0 || height <= 0) {
        return 0;
    }
    const auto cached = mImages.find(key);
    if (cached != mImages.end()) {
        return cached->second.texture;
    }
    // Mods hand over straight alpha; the image batch blends premultiplied.
    std::vector<std::uint8_t> premultiplied(static_cast<std::size_t>(width) * static_cast<std::size_t>(height) * 4);
    for (std::size_t index = 0; index < premultiplied.size() / 4; ++index) {
        const std::uint8_t alpha = rgba[index * 4 + 3];
        for (std::size_t channel = 0; channel < 3; ++channel) {
            premultiplied[index * 4 + channel] =
                static_cast<std::uint8_t>((static_cast<unsigned>(rgba[index * 4 + channel]) * alpha + 127) / 255);
        }
        premultiplied[index * 4 + 3] = alpha;
    }
    ImageEntry entry;
    entry.texture = Create(width, height, premultiplied.data());
    entry.width = width;
    entry.height = height;
    if (entry.texture == 0) {
        return 0;
    }
    mImages[key] = entry;
    return entry.texture;
}

GLuint ImageStore::FromEncoded(const std::string &key, const std::uint8_t *data, std::size_t size) {
    if (key.empty() || data == nullptr || size == 0) {
        return 0;
    }
    const auto cached = mImages.find(key);
    if (cached != mImages.end()) {
        return cached->second.texture;
    }
    std::vector<std::uint8_t> rgba;
    int width = 0;
    int height = 0;
    if (!Jni::DecodeImage(data, size, &rgba, &width, &height)) {
        return 0;
    }
    ImageEntry entry;
    entry.texture = Create(width, height, rgba.data());
    entry.width = width;
    entry.height = height;
    if (entry.texture == 0) {
        return 0;
    }
    mImages[key] = entry;
    return entry.texture;
}

GLuint ImageStore::FromResource(const std::string &key, const std::string &name) {
    if (key.empty() || name.empty()) {
        return 0;
    }
    const auto cached = mImages.find(key);
    if (cached != mImages.end()) {
        return cached->second.texture;
    }
    std::vector<std::uint8_t> rgba;
    int width = 0;
    int height = 0;
    if (!Jni::DecodeResource(name, &rgba, &width, &height)) {
        return 0;
    }
    ImageEntry entry;
    entry.texture = Create(width, height, rgba.data());
    entry.width = width;
    entry.height = height;
    if (entry.texture == 0) {
        return 0;
    }
    mImages[key] = entry;
    return entry.texture;
}

const ImageEntry *ImageStore::Find(const std::string &key) const {
    const auto cached = mImages.find(key);
    return cached != mImages.end() ? &cached->second : nullptr;
}

} // namespace copper::panel
