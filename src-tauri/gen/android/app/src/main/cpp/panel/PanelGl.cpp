// GLES helper implementation.

#include "PanelGl.h"

#include <string>

#include "PanelLog.h"

namespace copper::panel {

namespace {

void SetEnabled(GLenum capability, GLboolean enabled) {
    if (enabled == GL_TRUE) {
        glEnable(capability);
    } else {
        glDisable(capability);
    }
}

GLuint CompileShader(GLenum type, const char *source, const char *debugName) {
    const GLuint shader = glCreateShader(type);
    if (shader == 0) {
        log::Error("shader allocation failed for %s", debugName);
        return 0;
    }
    glShaderSource(shader, 1, &source, nullptr);
    glCompileShader(shader);
    GLint compiled = 0;
    glGetShaderiv(shader, GL_COMPILE_STATUS, &compiled);
    if (compiled == GL_FALSE) {
        GLint length = 0;
        glGetShaderiv(shader, GL_INFO_LOG_LENGTH, &length);
        if (length > 1) {
            std::string message(static_cast<std::size_t>(length), '\0');
            glGetShaderInfoLog(shader, length, nullptr, message.data());
            log::Error("shader compile failed for %s: %s", debugName, message.c_str());
        } else {
            log::Error("shader compile failed for %s", debugName);
        }
        glDeleteShader(shader);
        return 0;
    }
    return shader;
}

} // namespace

void SaveGlState(GlState &state) {
    state.program = 0;
    glGetIntegerv(GL_CURRENT_PROGRAM, &state.program);
    glGetIntegerv(GL_VERTEX_ARRAY_BINDING, &state.vertexArray);
    glGetIntegerv(GL_ARRAY_BUFFER_BINDING, &state.arrayBuffer);
    glGetIntegerv(GL_ELEMENT_ARRAY_BUFFER_BINDING, &state.elementBuffer);
    glGetIntegerv(GL_ACTIVE_TEXTURE, &state.activeTexture);
    glActiveTexture(GL_TEXTURE0);
    glGetIntegerv(GL_TEXTURE_BINDING_2D, &state.texture0);
    glActiveTexture(GL_TEXTURE1);
    glGetIntegerv(GL_TEXTURE_BINDING_2D, &state.texture1);
    glActiveTexture(GL_TEXTURE2);
    glGetIntegerv(GL_TEXTURE_BINDING_2D, &state.texture2);
    glGetIntegerv(GL_PIXEL_PACK_BUFFER_BINDING, &state.pixelPackBuffer);
    glGetIntegerv(GL_PIXEL_UNPACK_BUFFER_BINDING, &state.pixelUnpackBuffer);
    glActiveTexture(static_cast<GLenum>(state.activeTexture));
    glGetIntegerv(GL_DRAW_FRAMEBUFFER_BINDING, &state.drawFramebuffer);
    glGetIntegerv(GL_READ_FRAMEBUFFER_BINDING, &state.readFramebuffer);
    glGetIntegerv(GL_VIEWPORT, state.viewport);
    glGetIntegerv(GL_SCISSOR_BOX, state.scissorBox);
    state.scissorEnabled = glIsEnabled(GL_SCISSOR_TEST);
    state.depthEnabled = glIsEnabled(GL_DEPTH_TEST);
    state.blendEnabled = glIsEnabled(GL_BLEND);
    state.cullEnabled = glIsEnabled(GL_CULL_FACE);
    state.stencilEnabled = glIsEnabled(GL_STENCIL_TEST);
    state.rasterizerDiscard = glIsEnabled(GL_RASTERIZER_DISCARD);
    glGetBooleanv(GL_DEPTH_WRITEMASK, &state.depthMask);
    glGetBooleanv(GL_COLOR_WRITEMASK, state.colorMask);
    glGetIntegerv(GL_BLEND_SRC_RGB, &state.blendSrcRgb);
    glGetIntegerv(GL_BLEND_DST_RGB, &state.blendDstRgb);
    glGetIntegerv(GL_BLEND_SRC_ALPHA, &state.blendSrcAlpha);
    glGetIntegerv(GL_BLEND_DST_ALPHA, &state.blendDstAlpha);
    glGetIntegerv(GL_BLEND_EQUATION_RGB, &state.blendEquationRgb);
    glGetIntegerv(GL_BLEND_EQUATION_ALPHA, &state.blendEquationAlpha);
    glGetIntegerv(GL_DEPTH_FUNC, &state.depthFunc);
    glGetIntegerv(GL_CULL_FACE_MODE, &state.cullMode);
    glGetIntegerv(GL_FRONT_FACE, &state.frontFace);
    glGetIntegerv(GL_UNPACK_ALIGNMENT, &state.unpackAlignment);
    glGetIntegerv(GL_PACK_ALIGNMENT, &state.packAlignment);
    glGetIntegerv(GL_PACK_ROW_LENGTH, &state.packRowLength);
    glGetIntegerv(GL_PACK_SKIP_PIXELS, &state.packSkipPixels);
    glGetIntegerv(GL_PACK_SKIP_ROWS, &state.packSkipRows);
}

void RestoreGlState(const GlState &state) {
    glUseProgram(static_cast<GLuint>(state.program));
    glBindVertexArray(static_cast<GLuint>(state.vertexArray));
    glBindBuffer(GL_ARRAY_BUFFER, static_cast<GLuint>(state.arrayBuffer));
    glBindBuffer(GL_ELEMENT_ARRAY_BUFFER, static_cast<GLuint>(state.elementBuffer));
    glActiveTexture(GL_TEXTURE0);
    glBindTexture(GL_TEXTURE_2D, static_cast<GLuint>(state.texture0));
    glActiveTexture(GL_TEXTURE1);
    glBindTexture(GL_TEXTURE_2D, static_cast<GLuint>(state.texture1));
    glActiveTexture(GL_TEXTURE2);
    glBindTexture(GL_TEXTURE_2D, static_cast<GLuint>(state.texture2));
    glBindBuffer(GL_PIXEL_PACK_BUFFER, static_cast<GLuint>(state.pixelPackBuffer));
    glBindBuffer(GL_PIXEL_UNPACK_BUFFER, static_cast<GLuint>(state.pixelUnpackBuffer));
    glActiveTexture(static_cast<GLenum>(state.activeTexture));
    glBindFramebuffer(GL_DRAW_FRAMEBUFFER, static_cast<GLuint>(state.drawFramebuffer));
    glBindFramebuffer(GL_READ_FRAMEBUFFER, static_cast<GLuint>(state.readFramebuffer));
    glViewport(state.viewport[0], state.viewport[1], state.viewport[2], state.viewport[3]);
    glScissor(state.scissorBox[0], state.scissorBox[1], state.scissorBox[2], state.scissorBox[3]);
    SetEnabled(GL_SCISSOR_TEST, state.scissorEnabled);
    SetEnabled(GL_DEPTH_TEST, state.depthEnabled);
    SetEnabled(GL_BLEND, state.blendEnabled);
    SetEnabled(GL_CULL_FACE, state.cullEnabled);
    SetEnabled(GL_STENCIL_TEST, state.stencilEnabled);
    SetEnabled(GL_RASTERIZER_DISCARD, state.rasterizerDiscard);
    glDepthMask(state.depthMask);
    glColorMask(state.colorMask[0], state.colorMask[1], state.colorMask[2], state.colorMask[3]);
    glBlendFuncSeparate(static_cast<GLenum>(state.blendSrcRgb), static_cast<GLenum>(state.blendDstRgb),
                        static_cast<GLenum>(state.blendSrcAlpha), static_cast<GLenum>(state.blendDstAlpha));
    glBlendEquationSeparate(static_cast<GLenum>(state.blendEquationRgb), static_cast<GLenum>(state.blendEquationAlpha));
    glDepthFunc(static_cast<GLenum>(state.depthFunc));
    glCullFace(static_cast<GLenum>(state.cullMode));
    glFrontFace(static_cast<GLenum>(state.frontFace));
    glPixelStorei(GL_UNPACK_ALIGNMENT, state.unpackAlignment);
    glPixelStorei(GL_PACK_ALIGNMENT, state.packAlignment);
    glPixelStorei(GL_PACK_ROW_LENGTH, state.packRowLength);
    glPixelStorei(GL_PACK_SKIP_PIXELS, state.packSkipPixels);
    glPixelStorei(GL_PACK_SKIP_ROWS, state.packSkipRows);
}

void ApplyUiBlendState() {
    glDisable(GL_DEPTH_TEST);
    glDisable(GL_CULL_FACE);
    glDisable(GL_STENCIL_TEST);
    glDisable(GL_RASTERIZER_DISCARD);
    glEnable(GL_BLEND);
    glBlendEquationSeparate(GL_FUNC_ADD, GL_FUNC_ADD);
    glBlendFuncSeparate(GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA, GL_ONE, GL_ONE_MINUS_SRC_ALPHA);
    glDepthMask(GL_FALSE);
    glColorMask(GL_TRUE, GL_TRUE, GL_TRUE, GL_TRUE);
}

GLuint CompileProgram(const char *vertexSource, const char *fragmentSource, const char *debugName) {
    const GLuint vertex = CompileShader(GL_VERTEX_SHADER, vertexSource, debugName);
    if (vertex == 0) {
        return 0;
    }
    const GLuint fragment = CompileShader(GL_FRAGMENT_SHADER, fragmentSource, debugName);
    if (fragment == 0) {
        glDeleteShader(vertex);
        return 0;
    }
    const GLuint program = glCreateProgram();
    if (program == 0) {
        glDeleteShader(vertex);
        glDeleteShader(fragment);
        return 0;
    }
    glAttachShader(program, vertex);
    glAttachShader(program, fragment);
    glLinkProgram(program);
    glDeleteShader(vertex);
    glDeleteShader(fragment);
    GLint linked = 0;
    glGetProgramiv(program, GL_LINK_STATUS, &linked);
    if (linked == GL_FALSE) {
        GLint length = 0;
        glGetProgramiv(program, GL_INFO_LOG_LENGTH, &length);
        if (length > 1) {
            std::string message(static_cast<std::size_t>(length), '\0');
            glGetProgramInfoLog(program, length, nullptr, message.data());
            log::Error("program link failed for %s: %s", debugName, message.c_str());
        } else {
            log::Error("program link failed for %s", debugName);
        }
        glDeleteProgram(program);
        return 0;
    }
    return program;
}

void FullscreenQuad::Ensure() {
    if (mVertexArray != 0) {
        return;
    }
    static constexpr float kVertices[] = {
        -1.0f, -1.0f, 1.0f, -1.0f, -1.0f, 1.0f, -1.0f, 1.0f, 1.0f, -1.0f, 1.0f, 1.0f,
    };
    glGenVertexArrays(1, &mVertexArray);
    glGenBuffers(1, &mBuffer);
    glBindVertexArray(mVertexArray);
    glBindBuffer(GL_ARRAY_BUFFER, mBuffer);
    glBufferData(GL_ARRAY_BUFFER, sizeof(kVertices), kVertices, GL_STATIC_DRAW);
    glEnableVertexAttribArray(0);
    glVertexAttribPointer(0, 2, GL_FLOAT, GL_FALSE, 2 * sizeof(float), nullptr);
    glBindVertexArray(0);
}

void FullscreenQuad::Destroy() {
    if (mBuffer != 0) {
        glDeleteBuffers(1, &mBuffer);
        mBuffer = 0;
    }
    if (mVertexArray != 0) {
        glDeleteVertexArrays(1, &mVertexArray);
        mVertexArray = 0;
    }
}

void FullscreenQuad::Draw() {
    glBindVertexArray(mVertexArray);
    glDrawArrays(GL_TRIANGLES, 0, 6);
}

} // namespace copper::panel
