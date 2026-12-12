// Thin GLES helpers: state snapshot, program compilation and a fullscreen quad.
//
// The panel draws inside the game's own context, so every frame has to leave the
// GL state exactly as it found it. `GlState` records the state the panel touches
// (plus the neighbours that are cheap to save) and restores it afterwards.

#pragma once

#include <GLES3/gl3.h>

#include <cstdint>

namespace copper::panel {

struct GlState {
    GLint program = 0;
    GLint vertexArray = 0;
    GLint arrayBuffer = 0;
    GLint elementBuffer = 0;
    GLint activeTexture = 0;
    GLint texture0 = 0;
    GLint texture1 = 0;
    GLint texture2 = 0;
    GLint pixelPackBuffer = 0;
    GLint pixelUnpackBuffer = 0;
    GLint drawFramebuffer = 0;
    GLint readFramebuffer = 0;
    GLint viewport[4] = {0, 0, 0, 0};
    GLint scissorBox[4] = {0, 0, 0, 0};
    GLboolean scissorEnabled = GL_FALSE;
    GLboolean depthEnabled = GL_FALSE;
    GLboolean blendEnabled = GL_FALSE;
    GLboolean cullEnabled = GL_FALSE;
    GLboolean stencilEnabled = GL_FALSE;
    GLboolean rasterizerDiscard = GL_FALSE;
    GLboolean depthMask = GL_TRUE;
    GLboolean colorMask[4] = {GL_TRUE, GL_TRUE, GL_TRUE, GL_TRUE};
    GLint blendSrcRgb = 0;
    GLint blendDstRgb = 0;
    GLint blendSrcAlpha = 0;
    GLint blendDstAlpha = 0;
    GLint blendEquationRgb = 0;
    GLint blendEquationAlpha = 0;
    GLint depthFunc = 0;
    GLint cullMode = 0;
    GLint frontFace = 0;
    GLint unpackAlignment = 4;
    GLint packAlignment = 4;
    GLint packRowLength = 0;
    GLint packSkipPixels = 0;
    GLint packSkipRows = 0;
};

void SaveGlState(GlState &state);
void RestoreGlState(const GlState &state);

/** Applies the blend / depth / cull setup every panel draw call expects. */
void ApplyUiBlendState();

/** Compiles and links a program; returns 0 on failure and logs the driver message. */
GLuint CompileProgram(const char *vertexSource, const char *fragmentSource, const char *debugName);

class FullscreenQuad {
public:
    void Ensure();
    void Destroy();
    void Draw();

private:
    GLuint mVertexArray = 0;
    GLuint mBuffer = 0;
};

} // namespace copper::panel
