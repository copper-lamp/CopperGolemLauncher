// Glyph / icon atlas and mod image store.
//
// Text and monochrome icons share one R8 atlas so a whole UI layer can be drawn
// with a single batch. Entries are keyed by (font, size, text) and re-rasterised
// only when the string actually changes. A full atlas resets at the next frame
// boundary, after the current batch finishes using its texture coordinates.

#pragma once

#include <GLES3/gl3.h>

#include <cstdint>
#include <functional>
#include <string>
#include <string_view>
#include <unordered_map>
#include <vector>

#include "PanelJni.h"
#include "panel_icon_data.h"

namespace copper::panel {

struct AtlasEntry {
    float u0 = 0.0f;
    float v0 = 0.0f;
    float u1 = 0.0f;
    float v1 = 0.0f;
    int width = 0;
    int height = 0;
    float advance = 0.0f;
    float ascent = 0.0f;
    float descent = 0.0f;
    float pad = 0.0f;
};

class AlphaAtlas {
public:
    /** Creates the backing texture. Returns false when GL refuses. */
    bool Ensure(int size = 2048);
    void Destroy();
    /** Drops every cached entry; used after a context change. */
    void Invalidate();

    /** Sets how many rasterisations this frame may perform. */
    void BeginFrame(int rasterBudget);

    /**
     * Returns the cached bitmap for [text], rasterising it when needed.
     * Returns nullptr when the frame budget is exhausted or rasterisation fails.
     */
    const AtlasEntry *Text(int fontHandle, float sizePx, std::string_view text);
    const AtlasEntry *IconGlyph(Icon icon, float sizePx);

    /** Cached advance width; never consumes the raster budget. */
    float MeasureText(int fontHandle, float sizePx, std::string_view text);
    const TextMetrics *Metrics(int fontHandle, float sizePx);

    [[nodiscard]] GLuint Texture() const { return mTexture; }
    [[nodiscard]] bool Ready() const { return mTexture != 0; }
    [[nodiscard]] unsigned int Resets() const { return mResets; }

private:
    struct SizeKey {
        int handle = 0;
        float size = 0.0f;
        bool operator==(const SizeKey &other) const { return handle == other.handle && size == other.size; }
    };
    struct SizeKeyHash {
        std::size_t operator()(const SizeKey &key) const {
            return (static_cast<std::size_t>(key.handle) << 20) ^ std::hash<float>{}(key.size);
        }
    };

    struct TextHash {
        using is_transparent = void;
        std::size_t operator()(std::string_view text) const { return std::hash<std::string_view>{}(text); }
    };
    template <class T>
    using TextBucket = std::unordered_map<std::string, T, TextHash, std::equal_to<>>;

    bool Allocate(int width, int height, int *outX, int *outY);
    bool Upload(int x, int y, int width, int height, const std::uint8_t *alpha);
    void Reset();
    void CacheAdvance(const SizeKey &key, std::string_view text, float advance);

    GLuint mTexture = 0;
    int mSize = 2048;
    int mCursorX = 0;
    int mCursorY = 0;
    int mShelfHeight = 0;
    int mBudget = 0;
    unsigned int mResets = 0;
    bool mReady = false;

    bool mResetPending = false;
    std::size_t mMeasureCount = 0;
    std::unordered_map<SizeKey, TextBucket<AtlasEntry>, SizeKeyHash> mText;
    std::unordered_map<SizeKey, TextBucket<float>, SizeKeyHash> mMeasures;
    std::unordered_map<SizeKey, TextMetrics, SizeKeyHash> mMetrics;
    std::unordered_map<std::uint64_t, AtlasEntry> mIcons;
    std::vector<std::uint8_t> mScratch;
};

struct ImageEntry {
    GLuint texture = 0;
    int width = 0;
    int height = 0;
};

/** Owns the GL textures for mod images and coloured button icons. */
class ImageStore {
public:
    void Destroy();
    void Invalidate();
    void Remove(const std::string &key);

    /** Uploads raw RGBA (straight alpha) and premultiplies it. */
    GLuint FromRgba(const std::string &key, const std::uint8_t *rgba, int width, int height);
    /** Decodes PNG / WebP / JPEG bytes. */
    GLuint FromEncoded(const std::string &key, const std::uint8_t *data, std::size_t size);
    /** Resolves a drawable from the host package resources. */
    GLuint FromResource(const std::string &key, const std::string &name);

    [[nodiscard]] const ImageEntry *Find(const std::string &key) const;

private:
    GLuint Create(int width, int height, const std::uint8_t *rgba);

    std::unordered_map<std::string, ImageEntry> mImages;
};

} // namespace copper::panel
