// Immediate-mode batch renderer.
//
// Draw calls are appended to the current segment; a segment is closed whenever
// the clip rectangle changes, and segments are grouped into layers so a popup
// can be drawn on top of the content it covers. Inside a segment the batches are
// flushed in a fixed order (glass, shapes, solids, images, alpha text) which
// matches how the panel composes: backgrounds first, labels last. That keeps a
// whole layer at a handful of draw calls without breaking visual order.

#pragma once

#include <GLES3/gl3.h>

#include <cstdint>
#include <vector>

#include "PanelAtlas.h"
#include "PanelGlass.h"
#include "PanelTypes.h"

namespace copper::panel {

struct ShapeVertex {
    float pos[2];
    float local[2];
    float half[2];
    float misc[4];
    float shadowOffset[2];
    float fill[4];
    float stroke[4];
    float shadow[4];
};

struct QuadVertex {
    float pos[2];
    float uv[2];
    float color[4];
};

struct ImagePiece {
    GLuint texture = 0;
    Rect dst;
    Rect uv{0.0f, 0.0f, 1.0f, 1.0f};
    Color tint{1.0f, 1.0f, 1.0f, 1.0f};
};

struct GlassPiece {
    Rect bounds;
    GlassStyle style;
    float opacity = 1.0f;
};

class Renderer {
public:
    bool Ensure();
    void Destroy();

    void BeginFrame(int width, int height);

    void PushLayer();
    void PopLayer();

    void PushClip(const Rect &rect);
    void PopClip();
    [[nodiscard]] Rect CurrentClip() const;
    [[nodiscard]] bool ClipEnabled() const { return mClipCount > 0; }

    void DrawRoundedRect(const Rect &rect, float radius, const Color &fill, const Color &stroke = Color{},
                         float strokeWidth = 0.0f);
    void DrawShadowedRect(const Rect &rect, float radius, const Color &fill, const Shadow &shadow,
                          const Color &stroke = Color{}, float strokeWidth = 0.0f);
    void DrawCircle(const Vec2 &center, float radius, const Color &fill);
    void DrawLine(const Vec2 &from, const Vec2 &to, const Color &color, float width);
    void DrawTriangle(const Vec2 &a, const Vec2 &b, const Vec2 &c, const Color &color);
    void DrawAlpha(const Rect &dst, const AtlasEntry &entry, const Color &color);
    void DrawImage(GLuint texture, const Rect &dst, const Color &tint = Color{1.0f, 1.0f, 1.0f, 1.0f},
                   const Rect &uv = Rect{0.0f, 0.0f, 1.0f, 1.0f});
    void DrawGlass(const Rect &bounds, const GlassStyle &style, float opacity);

    /** True when at least one glass piece is queued this frame. */
    [[nodiscard]] bool NeedsBackdrop() const;
    [[nodiscard]] bool HasContent() const;

    /** Draws every queued layer. [backdrop] may be null when glass is unavailable. */
    void Flush(const GlassBackdrop *backdrop, GLuint alphaTexture);

    [[nodiscard]] int ScreenWidth() const { return mWidth; }
    [[nodiscard]] int ScreenHeight() const { return mHeight; }

private:
    struct Segment {
        bool hasClip = false;
        Rect clip;
        std::vector<ShapeVertex> shapes;
        std::vector<QuadVertex> solids;
        std::vector<QuadVertex> alphas;
        std::vector<ImagePiece> images;
        std::vector<GlassPiece> glass;
    };

    Segment &CurrentSegment();
    void BeginSegment();

    int mWidth = 0;
    int mHeight = 0;

    std::vector<Segment> mSegmentPool;
    std::size_t mSegmentCount = 0;
    std::vector<std::vector<std::size_t>> mLayerSegments;
    std::size_t mLayerCount = 0;
    std::vector<Rect> mClipStack;
    std::size_t mClipCount = 0;
    bool mClipDirty = true;
    int mCurrentSegment = -1;

    GLuint mShapeProgram = 0;
    GLuint mSolidProgram = 0;
    GLuint mAlphaProgram = 0;
    GLuint mImageProgram = 0;
    GLuint mShapeVertexArray = 0;
    GLuint mShapeBuffer = 0;
    GLuint mQuadVertexArray = 0;
    GLuint mQuadBuffer = 0;

    GlassRenderer mGlass;
    std::vector<ShapeVertex> mScratchShapes;
    std::vector<QuadVertex> mScratchQuads;
};

} // namespace copper::panel
