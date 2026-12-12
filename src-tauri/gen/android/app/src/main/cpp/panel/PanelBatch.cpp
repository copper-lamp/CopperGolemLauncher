// Immediate-mode batch renderer implementation.

#include "PanelBatch.h"

#include <algorithm>
#include <cmath>
#include <cstddef>

#include "PanelGl.h"
#include "PanelLog.h"
#include "PanelShaders.h"

namespace copper::panel {

namespace {

void SetVertexAttrib(GLuint index, GLint size, std::size_t offset, std::size_t stride) {
    glEnableVertexAttribArray(index);
    glVertexAttribPointer(index, size, GL_FLOAT, GL_FALSE, static_cast<GLsizei>(stride),
                          reinterpret_cast<const void *>(offset));
}

} // namespace

bool Renderer::Ensure() {
    if (mShapeProgram != 0) {
        return true;
    }
    mShapeProgram = CompileProgram(shaders::kShapeVertex, shaders::kShapeFragment, "panel-shape");
    mSolidProgram = CompileProgram(shaders::kQuadVertex, shaders::kSolidFragment, "panel-solid");
    mAlphaProgram = CompileProgram(shaders::kQuadVertex, shaders::kAlphaFragment, "panel-alpha");
    mImageProgram = CompileProgram(shaders::kQuadVertex, shaders::kImageFragment, "panel-image");
    if (mShapeProgram == 0 || mSolidProgram == 0 || mAlphaProgram == 0 || mImageProgram == 0) {
        Destroy();
        return false;
    }

    glGenVertexArrays(1, &mShapeVertexArray);
    glGenBuffers(1, &mShapeBuffer);
    glBindVertexArray(mShapeVertexArray);
    glBindBuffer(GL_ARRAY_BUFFER, mShapeBuffer);
    const std::size_t shapeStride = sizeof(ShapeVertex);
    SetVertexAttrib(0, 2, offsetof(ShapeVertex, pos), shapeStride);
    SetVertexAttrib(1, 2, offsetof(ShapeVertex, local), shapeStride);
    SetVertexAttrib(2, 2, offsetof(ShapeVertex, half), shapeStride);
    SetVertexAttrib(3, 4, offsetof(ShapeVertex, misc), shapeStride);
    SetVertexAttrib(4, 2, offsetof(ShapeVertex, shadowOffset), shapeStride);
    SetVertexAttrib(5, 4, offsetof(ShapeVertex, fill), shapeStride);
    SetVertexAttrib(6, 4, offsetof(ShapeVertex, stroke), shapeStride);
    SetVertexAttrib(7, 4, offsetof(ShapeVertex, shadow), shapeStride);

    glGenVertexArrays(1, &mQuadVertexArray);
    glGenBuffers(1, &mQuadBuffer);
    glBindVertexArray(mQuadVertexArray);
    glBindBuffer(GL_ARRAY_BUFFER, mQuadBuffer);
    const std::size_t quadStride = sizeof(QuadVertex);
    SetVertexAttrib(0, 2, offsetof(QuadVertex, pos), quadStride);
    SetVertexAttrib(1, 2, offsetof(QuadVertex, uv), quadStride);
    SetVertexAttrib(2, 4, offsetof(QuadVertex, color), quadStride);

    glBindVertexArray(0);
    glBindBuffer(GL_ARRAY_BUFFER, 0);
    if (!mShapeVertexArray || !mShapeBuffer || !mQuadVertexArray || !mQuadBuffer) {
        Destroy();
        return false;
    }
    return true;
}

void Renderer::Destroy() {
    if (mShapeBuffer != 0) {
        glDeleteBuffers(1, &mShapeBuffer);
        mShapeBuffer = 0;
    }
    if (mShapeVertexArray != 0) {
        glDeleteVertexArrays(1, &mShapeVertexArray);
        mShapeVertexArray = 0;
    }
    if (mQuadBuffer != 0) {
        glDeleteBuffers(1, &mQuadBuffer);
        mQuadBuffer = 0;
    }
    if (mQuadVertexArray != 0) {
        glDeleteVertexArrays(1, &mQuadVertexArray);
        mQuadVertexArray = 0;
    }
    for (GLuint *program : {&mShapeProgram, &mSolidProgram, &mAlphaProgram, &mImageProgram}) {
        if (*program != 0) {
            glDeleteProgram(*program);
            *program = 0;
        }
    }
    mGlass.Destroy();
    mSegmentPool.clear();
    mSegmentCount = 0;
    mLayerSegments.clear();
    mLayerCount = 0;
    mClipStack.clear();
    mClipCount = 0;
    mCurrentSegment = -1;
}

void Renderer::BeginFrame(int width, int height) {
    mWidth = width;
    mHeight = height;
    for (std::size_t index = 0; index < mSegmentCount; ++index) {
        Segment &segment = mSegmentPool[index];
        segment.shapes.clear();
        segment.solids.clear();
        segment.alphas.clear();
        segment.images.clear();
        segment.glass.clear();
    }
    mSegmentCount = 0;
    for (std::size_t index = 0; index < mLayerCount; ++index) {
        mLayerSegments[index].clear();
    }
    mLayerCount = 0;
    mClipCount = 0;
    mClipDirty = true;
    mCurrentSegment = -1;
    PushLayer();
}

void Renderer::PushLayer() {
    if (mLayerCount == mLayerSegments.size()) {
        mLayerSegments.emplace_back();
    }
    mLayerSegments[mLayerCount].clear();
    ++mLayerCount;
    mCurrentSegment = -1;
    mClipDirty = true;
}

void Renderer::PopLayer() {
    if (mLayerCount > 1) {
        --mLayerCount;
    }
    mCurrentSegment = -1;
    mClipDirty = true;
}

void Renderer::PushClip(const Rect &rect) {
    Rect next = rect;
    if (mClipCount > 0) {
        next = mClipStack[mClipCount - 1].Intersect(rect);
    }
    if (mClipCount == mClipStack.size()) {
        mClipStack.push_back(next);
    } else {
        mClipStack[mClipCount] = next;
    }
    ++mClipCount;
    mClipDirty = true;
}

void Renderer::PopClip() {
    if (mClipCount > 0) {
        --mClipCount;
        mClipDirty = true;
    }
}

Rect Renderer::CurrentClip() const {
    if (mClipCount == 0) {
        return Rect{0.0f, 0.0f, static_cast<float>(mWidth), static_cast<float>(mHeight)};
    }
    return mClipStack[mClipCount - 1];
}

void Renderer::BeginSegment() {
    if (mSegmentCount == mSegmentPool.size()) {
        mSegmentPool.emplace_back();
    }
    Segment &segment = mSegmentPool[mSegmentCount];
    segment.hasClip = mClipCount > 0;
    segment.clip = CurrentClip();
    mLayerSegments[mLayerCount - 1].push_back(mSegmentCount);
    mCurrentSegment = static_cast<int>(mSegmentCount);
    ++mSegmentCount;
    mClipDirty = false;
}

Renderer::Segment &Renderer::CurrentSegment() {
    if (mCurrentSegment < 0 || mClipDirty) {
        BeginSegment();
    }
    return mSegmentPool[static_cast<std::size_t>(mCurrentSegment)];
}

void Renderer::DrawRoundedRect(const Rect &rect, float radius, const Color &fill, const Color &stroke,
                               float strokeWidth) {
    DrawShadowedRect(rect, radius, fill, Shadow{}, stroke, strokeWidth);
}

void Renderer::DrawShadowedRect(const Rect &rect, float radius, const Color &fill, const Shadow &shadow,
                                const Color &stroke, float strokeWidth) {
    if (rect.w <= 0.0f || rect.h <= 0.0f) {
        return;
    }
    if (!fill.Visible() && !stroke.Visible() && !shadow.Enabled()) {
        return;
    }
    const float pad = shadow.Enabled() ? shadow.blur + std::max(std::fabs(shadow.offsetX), std::fabs(shadow.offsetY)) + 1.0f
                                       : 1.0f;
    const float centerX = rect.CenterX();
    const float centerY = rect.CenterY();
    const float halfW = rect.w * 0.5f;
    const float halfH = rect.h * 0.5f;

    ShapeVertex vertex;
    vertex.half[0] = halfW;
    vertex.half[1] = halfH;
    vertex.misc[0] = radius;
    vertex.misc[1] = strokeWidth;
    vertex.misc[2] = shadow.blur;
    vertex.misc[3] = 0.0f;
    vertex.shadowOffset[0] = shadow.offsetX;
    vertex.shadowOffset[1] = shadow.offsetY;
    vertex.fill[0] = fill.r;
    vertex.fill[1] = fill.g;
    vertex.fill[2] = fill.b;
    vertex.fill[3] = fill.a;
    vertex.stroke[0] = stroke.r;
    vertex.stroke[1] = stroke.g;
    vertex.stroke[2] = stroke.b;
    vertex.stroke[3] = stroke.a;
    vertex.shadow[0] = shadow.color.r;
    vertex.shadow[1] = shadow.color.g;
    vertex.shadow[2] = shadow.color.b;
    vertex.shadow[3] = shadow.color.a;

    const float corners[4][2] = {
        {-1.0f, -1.0f}, {-1.0f, 1.0f}, {1.0f, 1.0f}, {1.0f, -1.0f},
    };
    const int order[6] = {0, 1, 2, 0, 2, 3};
    Segment &segment = CurrentSegment();
    segment.shapes.reserve(segment.shapes.size() + 6);
    for (int index : order) {
        vertex.pos[0] = centerX + corners[index][0] * (halfW + pad);
        vertex.pos[1] = centerY + corners[index][1] * (halfH + pad);
        vertex.local[0] = corners[index][0] * (halfW + pad);
        vertex.local[1] = corners[index][1] * (halfH + pad);
        segment.shapes.push_back(vertex);
    }
}

void Renderer::DrawCircle(const Vec2 &center, float radius, const Color &fill) {
    DrawRoundedRect(Rect{center.x - radius, center.y - radius, radius * 2.0f, radius * 2.0f}, radius, fill);
}

void Renderer::DrawLine(const Vec2 &from, const Vec2 &to, const Color &color, float width) {
    if (!color.Visible() || width <= 0.0f) {
        return;
    }
    const Vec2 delta = to - from;
    const float length = Length(delta);
    if (length <= 0.0001f) {
        return;
    }
    const float half = width * 0.5f;
    const float nx = -delta.y / length * half;
    const float ny = delta.x / length * half;

    QuadVertex vertex;
    vertex.uv[0] = 0.0f;
    vertex.uv[1] = 0.0f;
    vertex.color[0] = color.r;
    vertex.color[1] = color.g;
    vertex.color[2] = color.b;
    vertex.color[3] = color.a;

    const Vec2 points[4] = {
        {from.x + nx, from.y + ny}, {from.x - nx, from.y - ny}, {to.x - nx, to.y - ny}, {to.x + nx, to.y + ny},
    };
    const int order[6] = {0, 1, 2, 0, 2, 3};
    Segment &segment = CurrentSegment();
    segment.solids.reserve(segment.solids.size() + 6);
    for (int index : order) {
        vertex.pos[0] = points[index].x;
        vertex.pos[1] = points[index].y;
        segment.solids.push_back(vertex);
    }
}

void Renderer::DrawTriangle(const Vec2 &a, const Vec2 &b, const Vec2 &c, const Color &color) {
    if (!color.Visible()) {
        return;
    }
    QuadVertex vertex;
    vertex.uv[0] = 0.0f;
    vertex.uv[1] = 0.0f;
    vertex.color[0] = color.r;
    vertex.color[1] = color.g;
    vertex.color[2] = color.b;
    vertex.color[3] = color.a;

    Segment &segment = CurrentSegment();
    segment.solids.reserve(segment.solids.size() + 3);
    const Vec2 points[3] = {a, b, c};
    for (const Vec2 &point : points) {
        vertex.pos[0] = point.x;
        vertex.pos[1] = point.y;
        segment.solids.push_back(vertex);
    }
}

void Renderer::DrawAlpha(const Rect &dst, const AtlasEntry &entry, const Color &color) {
    if (!color.Visible() || dst.w <= 0.0f || dst.h <= 0.0f) {
        return;
    }
    QuadVertex vertex;
    vertex.color[0] = color.r;
    vertex.color[1] = color.g;
    vertex.color[2] = color.b;
    vertex.color[3] = color.a;

    const float x0 = dst.x;
    const float y0 = dst.y;
    const float x1 = dst.x + dst.w;
    const float y1 = dst.y + dst.h;
    const float uvs[4][2] = {
        {entry.u0, entry.v0}, {entry.u0, entry.v1}, {entry.u1, entry.v1}, {entry.u1, entry.v0},
    };
    const float positions[4][2] = {
        {x0, y0}, {x0, y1}, {x1, y1}, {x1, y0},
    };
    const int order[6] = {0, 1, 2, 0, 2, 3};
    Segment &segment = CurrentSegment();
    segment.alphas.reserve(segment.alphas.size() + 6);
    for (int index : order) {
        vertex.pos[0] = positions[index][0];
        vertex.pos[1] = positions[index][1];
        vertex.uv[0] = uvs[index][0];
        vertex.uv[1] = uvs[index][1];
        segment.alphas.push_back(vertex);
    }
}

void Renderer::DrawImage(GLuint texture, const Rect &dst, const Color &tint, const Rect &uv) {
    if (texture == 0 || dst.w <= 0.0f || dst.h <= 0.0f) {
        return;
    }
    ImagePiece piece;
    piece.texture = texture;
    piece.dst = dst;
    piece.uv = uv;
    piece.tint = tint;
    CurrentSegment().images.push_back(piece);
}

void Renderer::DrawGlass(const Rect &bounds, const GlassStyle &style, float opacity) {
    if (bounds.w <= 0.0f || bounds.h <= 0.0f || opacity <= 0.001f) {
        return;
    }
    GlassPiece piece;
    piece.bounds = bounds;
    piece.style = style;
    piece.opacity = opacity;
    CurrentSegment().glass.push_back(piece);
}

bool Renderer::NeedsBackdrop() const {
    for (std::size_t index = 0; index < mSegmentCount; ++index) {
        if (!mSegmentPool[index].glass.empty()) {
            return true;
        }
    }
    return false;
}

bool Renderer::HasContent() const { return mSegmentCount > 0; }

void Renderer::Flush(const GlassBackdrop *backdrop, GLuint alphaTexture) {
    ApplyUiBlendState();
    glActiveTexture(GL_TEXTURE0);

    const bool glassReady = mGlass.Ensure();

    for (std::size_t layer = 0; layer < mLayerCount; ++layer) {
        for (const std::size_t segmentIndex : mLayerSegments[layer]) {
            const Segment &segment = mSegmentPool[segmentIndex];
            if (segment.shapes.empty() && segment.solids.empty() && segment.alphas.empty() && segment.images.empty() &&
                segment.glass.empty()) {
                continue;
            }
            if (segment.hasClip) {
                const Rect &clip = segment.clip;
                const int scissorX = static_cast<int>(std::floor(clip.x));
                const int scissorY = static_cast<int>(std::floor(static_cast<float>(mHeight) - (clip.y + clip.h)));
                const int scissorW = static_cast<int>(std::ceil(clip.w));
                const int scissorH = static_cast<int>(std::ceil(clip.h));
                if (scissorW <= 0 || scissorH <= 0) {
                    continue;
                }
                glEnable(GL_SCISSOR_TEST);
                glScissor(scissorX, scissorY, scissorW, scissorH);
            } else {
                glDisable(GL_SCISSOR_TEST);
            }

            if (!segment.glass.empty()) {
                glBlendFuncSeparate(GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA, GL_ONE, GL_ONE_MINUS_SRC_ALPHA);
                for (const GlassPiece &piece : segment.glass) {
                    if (backdrop != nullptr && backdrop->Ready() && glassReady) {
                        mGlass.Draw(piece.bounds, piece.style, piece.opacity, *backdrop, mWidth, mHeight);
                    } else {
                        // No backdrop: degrade to a tinted rounded rectangle.
                        ShapeVertex vertex;
                        const Rect &rect = piece.bounds;
                        const float pad = 1.0f;
                        const float corners[4][2] = {{-1.0f, -1.0f}, {-1.0f, 1.0f}, {1.0f, 1.0f}, {1.0f, -1.0f}};
                        const int order[6] = {0, 1, 2, 0, 2, 3};
                        vertex.half[0] = rect.w * 0.5f;
                        vertex.half[1] = rect.h * 0.5f;
                        vertex.misc[0] = piece.style.radius;
                        vertex.misc[1] = 0.0f;
                        vertex.misc[2] = 0.0f;
                        vertex.misc[3] = 0.0f;
                        vertex.shadowOffset[0] = 0.0f;
                        vertex.shadowOffset[1] = 0.0f;
                        const Color fill = piece.style.fallback.ScaledAlpha(piece.opacity);
                        vertex.fill[0] = fill.r;
                        vertex.fill[1] = fill.g;
                        vertex.fill[2] = fill.b;
                        vertex.fill[3] = fill.a;
                        vertex.stroke[0] = 0.0f;
                        vertex.stroke[1] = 0.0f;
                        vertex.stroke[2] = 0.0f;
                        vertex.stroke[3] = 0.0f;
                        vertex.shadow[0] = 0.0f;
                        vertex.shadow[1] = 0.0f;
                        vertex.shadow[2] = 0.0f;
                        vertex.shadow[3] = 0.0f;
                        mScratchShapes.clear();
                        mScratchShapes.reserve(6);
                        for (int index : order) {
                            vertex.pos[0] = rect.CenterX() + corners[index][0] * (rect.w * 0.5f + pad);
                            vertex.pos[1] = rect.CenterY() + corners[index][1] * (rect.h * 0.5f + pad);
                            vertex.local[0] = corners[index][0] * (rect.w * 0.5f + pad);
                            vertex.local[1] = corners[index][1] * (rect.h * 0.5f + pad);
                            mScratchShapes.push_back(vertex);
                        }
                        glUseProgram(mShapeProgram);
                        glBindVertexArray(mShapeVertexArray);
                        glBindBuffer(GL_ARRAY_BUFFER, mShapeBuffer);
                        glBufferData(GL_ARRAY_BUFFER,
                                     static_cast<GLsizeiptr>(mScratchShapes.size() * sizeof(ShapeVertex)),
                                     mScratchShapes.data(), GL_DYNAMIC_DRAW);
                        glUniform2f(glGetUniformLocation(mShapeProgram, "u_ScreenSize"), static_cast<float>(mWidth),
                                    static_cast<float>(mHeight));
                        glDrawArrays(GL_TRIANGLES, 0, static_cast<GLsizei>(mScratchShapes.size()));
                    }
                }
            }

            if (!segment.shapes.empty()) {
                glBlendFuncSeparate(GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA, GL_ONE, GL_ONE_MINUS_SRC_ALPHA);
                glUseProgram(mShapeProgram);
                glUniform2f(glGetUniformLocation(mShapeProgram, "u_ScreenSize"), static_cast<float>(mWidth),
                            static_cast<float>(mHeight));
                glBindVertexArray(mShapeVertexArray);
                glBindBuffer(GL_ARRAY_BUFFER, mShapeBuffer);
                glBufferData(GL_ARRAY_BUFFER, static_cast<GLsizeiptr>(segment.shapes.size() * sizeof(ShapeVertex)),
                             segment.shapes.data(), GL_DYNAMIC_DRAW);
                glDrawArrays(GL_TRIANGLES, 0, static_cast<GLsizei>(segment.shapes.size()));
            }

            if (!segment.solids.empty()) {
                glBlendFuncSeparate(GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA, GL_ONE, GL_ONE_MINUS_SRC_ALPHA);
                glUseProgram(mSolidProgram);
                glUniform2f(glGetUniformLocation(mSolidProgram, "u_ScreenSize"), static_cast<float>(mWidth),
                            static_cast<float>(mHeight));
                glBindVertexArray(mQuadVertexArray);
                glBindBuffer(GL_ARRAY_BUFFER, mQuadBuffer);
                glBufferData(GL_ARRAY_BUFFER, static_cast<GLsizeiptr>(segment.solids.size() * sizeof(QuadVertex)),
                             segment.solids.data(), GL_DYNAMIC_DRAW);
                glDrawArrays(GL_TRIANGLES, 0, static_cast<GLsizei>(segment.solids.size()));
            }

            if (!segment.images.empty()) {
                // Textures are premultiplied, so the image batch uses premultiplied blending.
                glBlendFuncSeparate(GL_ONE, GL_ONE_MINUS_SRC_ALPHA, GL_ONE, GL_ONE_MINUS_SRC_ALPHA);
                glUseProgram(mImageProgram);
                glUniform2f(glGetUniformLocation(mImageProgram, "u_ScreenSize"), static_cast<float>(mWidth),
                            static_cast<float>(mHeight));
                glUniform1i(glGetUniformLocation(mImageProgram, "u_Texture"), 0);
                glBindVertexArray(mQuadVertexArray);
                glBindBuffer(GL_ARRAY_BUFFER, mQuadBuffer);
                glActiveTexture(GL_TEXTURE0);
                GLuint boundTexture = 0;
                std::vector<QuadVertex> &vertices = mScratchQuads;
                vertices.clear();
                for (const ImagePiece &piece : segment.images) {
                    if (piece.texture != boundTexture) {
                        if (!vertices.empty()) {
                            glBufferData(GL_ARRAY_BUFFER, static_cast<GLsizeiptr>(vertices.size() * sizeof(QuadVertex)),
                                         vertices.data(), GL_DYNAMIC_DRAW);
                            glDrawArrays(GL_TRIANGLES, 0, static_cast<GLsizei>(vertices.size()));
                            vertices.clear();
                        }
                        glBindTexture(GL_TEXTURE_2D, piece.texture);
                        boundTexture = piece.texture;
                    }
                    QuadVertex vertex;
                    vertex.color[0] = piece.tint.r * piece.tint.a;
                    vertex.color[1] = piece.tint.g * piece.tint.a;
                    vertex.color[2] = piece.tint.b * piece.tint.a;
                    vertex.color[3] = piece.tint.a;
                    const float x0 = piece.dst.x;
                    const float y0 = piece.dst.y;
                    const float x1 = piece.dst.x + piece.dst.w;
                    const float y1 = piece.dst.y + piece.dst.h;
                    const float positions[4][2] = {{x0, y0}, {x0, y1}, {x1, y1}, {x1, y0}};
                    const float uvs[4][2] = {
                        {piece.uv.x, piece.uv.y},
                        {piece.uv.x, piece.uv.y + piece.uv.h},
                        {piece.uv.x + piece.uv.w, piece.uv.y + piece.uv.h},
                        {piece.uv.x + piece.uv.w, piece.uv.y},
                    };
                    const int order[6] = {0, 1, 2, 0, 2, 3};
                    for (int index : order) {
                        vertex.pos[0] = positions[index][0];
                        vertex.pos[1] = positions[index][1];
                        vertex.uv[0] = uvs[index][0];
                        vertex.uv[1] = uvs[index][1];
                        vertices.push_back(vertex);
                    }
                }
                if (!vertices.empty()) {
                    glBufferData(GL_ARRAY_BUFFER, static_cast<GLsizeiptr>(vertices.size() * sizeof(QuadVertex)),
                                 vertices.data(), GL_DYNAMIC_DRAW);
                    glDrawArrays(GL_TRIANGLES, 0, static_cast<GLsizei>(vertices.size()));
                }
            }

            if (!segment.alphas.empty()) {
                glBlendFuncSeparate(GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA, GL_ONE, GL_ONE_MINUS_SRC_ALPHA);
                glUseProgram(mAlphaProgram);
                glUniform2f(glGetUniformLocation(mAlphaProgram, "u_ScreenSize"), static_cast<float>(mWidth),
                            static_cast<float>(mHeight));
                glUniform1i(glGetUniformLocation(mAlphaProgram, "u_Texture"), 0);
                glActiveTexture(GL_TEXTURE0);
                glBindTexture(GL_TEXTURE_2D, alphaTexture);
                glBindVertexArray(mQuadVertexArray);
                glBindBuffer(GL_ARRAY_BUFFER, mQuadBuffer);
                glBufferData(GL_ARRAY_BUFFER, static_cast<GLsizeiptr>(segment.alphas.size() * sizeof(QuadVertex)),
                             segment.alphas.data(), GL_DYNAMIC_DRAW);
                glDrawArrays(GL_TRIANGLES, 0, static_cast<GLsizei>(segment.alphas.size()));
            }
        }
    }

    glDisable(GL_SCISSOR_TEST);
    glBindVertexArray(0);
    glBlendFuncSeparate(GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA, GL_ONE, GL_ONE_MINUS_SRC_ALPHA);
}

} // namespace copper::panel
