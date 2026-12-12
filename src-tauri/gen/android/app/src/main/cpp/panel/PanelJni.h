// JNI bridge for everything the panel cannot do natively on Android.
//
// Text is rasterised by the platform text stack (shaping, CJK fallback and
// system fonts come for free) into a scratch bitmap whose alpha channel is
// copied into the panel atlas. Images are decoded by `BitmapFactory`. All calls
// are safe to make from the game render thread: the thread attaches itself once
// as a daemon and every JNI failure is swallowed.

#pragma once

#include <jni.h>

#include <cstdint>
#include <string>
#include <string_view>
#include <vector>

namespace copper::panel {

struct TextMetrics {
    float advance = 0.0f;
    float ascent = 0.0f;   // negative
    float descent = 0.0f;  // positive
    float top = 0.0f;
    float bottom = 0.0f;
    float leading = 0.0f;

    [[nodiscard]] float LineHeight() const { return descent - ascent; }
};

class Jni {
public:
    static constexpr int kTextPadding = 2;

    static void SetJavaVm(JavaVM *vm);
    static void SetActivity(JNIEnv *env, jobject activity);
    static void ClearActivity();
    static void Shutdown();

    /** Attaches the calling thread when needed and returns a usable JNIEnv. */
    static JNIEnv *Env();

    /**
     * Resolves a font handle. An empty [fontId] selects the system sans-serif
     * family with the requested weight (400 / 500 / 700); otherwise the handle
     * refers to the typeface registered for that id through [RegisterFontFile].
     * Handle 0 uses the panel default (system sans-serif at weight 500).
     */
    static int FontHandle(const std::string &fontId, int weight);
    /** Maps a mod font id to the file the panel wrote its bytes to. */
    static void RegisterFontFile(const std::string &fontId, const std::string &path);
    static bool LoadTypefaceFromFile(const std::string &path, int *handle);

    static bool FontMetrics(int fontHandle, float sizePx, TextMetrics *metrics);
    static bool MeasureText(int fontHandle, float sizePx, std::string_view text, float *advance);
    static bool RasterizeText(int fontHandle, float sizePx, std::string_view text, std::vector<std::uint8_t> *alpha,
                              int *width, int *height, TextMetrics *metrics);

    /** Decodes PNG / WebP / JPEG bytes into premultiplied RGBA. */
    static bool DecodeImage(const std::uint8_t *data, std::size_t size, std::vector<std::uint8_t> *rgba, int *width,
                            int *height);
    /** Resolves a drawable from the host package resources into premultiplied RGBA. */
    static bool DecodeResource(const std::string &name, std::vector<std::uint8_t> *rgba, int *width, int *height);
};

} // namespace copper::panel
