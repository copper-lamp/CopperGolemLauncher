// JNI bridge implementation.

#include "PanelJni.h"

#include <android/log.h>

#include <cstring>
#include <map>
#include <mutex>
#include <string>
#include <vector>

#include "PanelLog.h"
#include "PanelTypes.h"

namespace copper::panel {

namespace {

constexpr int kScratchWidth = 2048;
constexpr int kScratchHeight = 192;

struct ClassCache {
    jclass paint = nullptr;
    jclass canvas = nullptr;
    jclass bitmap = nullptr;
    jclass bitmapConfig = nullptr;
    jclass typeface = nullptr;
    jclass bitmapFactory = nullptr;
    jclass bitmapFactoryOptions = nullptr;
    jclass resources = nullptr;
    jclass drawable = nullptr;
    jclass bitmapDrawable = nullptr;
    jclass fontMetrics = nullptr;
    jclass string = nullptr;

    jmethodID paintCtor = nullptr;
    jmethodID setTypeface = nullptr;
    jmethodID setTextSize = nullptr;
    jmethodID setAntiAlias = nullptr;
    jmethodID setSubpixel = nullptr;
    jmethodID setColor = nullptr;
    jmethodID measureText = nullptr;
    jmethodID getFontMetrics = nullptr;

    jmethodID canvasCtor = nullptr;
    jmethodID canvasSave = nullptr;
    jmethodID canvasRestore = nullptr;
    jmethodID canvasClipRect = nullptr;
    jmethodID canvasDrawText = nullptr;

    jmethodID bitmapCreate = nullptr;
    jmethodID bitmapEraseColor = nullptr;
    jmethodID bitmapGetPixels = nullptr;
    jmethodID bitmapGetWidth = nullptr;
    jmethodID bitmapGetHeight = nullptr;

    jmethodID typefaceCreate = nullptr;
    jmethodID typefaceCreateFromFile = nullptr;

    jmethodID decodeByteArray = nullptr;
    jmethodID decodeResource = nullptr;
    jmethodID optionsCtor = nullptr;

    jmethodID resourcesGetIdentifier = nullptr;
    jmethodID resourcesGetDrawable = nullptr;
    jmethodID drawableGetBitmap = nullptr;
    jmethodID contextGetResources = nullptr;
    jmethodID contextGetPackageName = nullptr;

    jfieldID configArgb8888 = nullptr;
    jfieldID metricsAscent = nullptr;
    jfieldID metricsDescent = nullptr;
    jfieldID metricsTop = nullptr;
    jfieldID metricsBottom = nullptr;
    jfieldID metricsLeading = nullptr;
    jfieldID optionsInScaled = nullptr;
};

JavaVM *g_vm = nullptr;
jobject g_activity = nullptr;
std::mutex g_mutex;
ClassCache g_classes;
bool g_classesReady = false;

jobject g_paint = nullptr;
jobject g_scratchBitmap = nullptr;
jobject g_scratchCanvas = nullptr;
jintArray g_scratchPixels = nullptr;
std::vector<jint> g_pixelBuffer;

struct FontEntry {
    std::string key;
    jobject typeface = nullptr;
};
std::vector<FontEntry> g_fonts;
std::map<std::string, std::string> g_fontFiles;

struct MetricsKey {
    int handle = 0;
    int size = 0;
    bool operator<(const MetricsKey &other) const {
        if (handle != other.handle) {
            return handle < other.handle;
        }
        return size < other.size;
    }
};
std::map<MetricsKey, TextMetrics> g_metrics;

void ClearException(JNIEnv *env) {
    if (env->ExceptionCheck() != JNI_FALSE) {
        env->ExceptionClear();
    }
}

jclass FindGlobalClass(JNIEnv *env, const char *name) {
    jclass local = env->FindClass(name);
    if (local == nullptr) {
        ClearException(env);
        log::Error("missing Java class %s", name);
        return nullptr;
    }
    jclass global = static_cast<jclass>(env->NewGlobalRef(local));
    env->DeleteLocalRef(local);
    return global;
}

jmethodID Method(JNIEnv *env, jclass owner, const char *name, const char *signature) {
    if (owner == nullptr) {
        return nullptr;
    }
    jmethodID id = env->GetMethodID(owner, name, signature);
    if (id == nullptr) {
        ClearException(env);
        log::Error("missing method %s%s", name, signature);
    }
    return id;
}

jmethodID StaticMethod(JNIEnv *env, jclass owner, const char *name, const char *signature) {
    if (owner == nullptr) {
        return nullptr;
    }
    jmethodID id = env->GetStaticMethodID(owner, name, signature);
    if (id == nullptr) {
        ClearException(env);
        log::Error("missing static method %s%s", name, signature);
    }
    return id;
}

jfieldID Field(JNIEnv *env, jclass owner, const char *name, const char *signature) {
    if (owner == nullptr) {
        return nullptr;
    }
    jfieldID id = env->GetFieldID(owner, name, signature);
    if (id == nullptr) {
        ClearException(env);
        log::Error("missing field %s%s", name, signature);
    }
    return id;
}

bool EnsureClasses(JNIEnv *env) {
    if (g_classesReady) {
        return true;
    }
    ClassCache &classes = g_classes;
    classes.paint = FindGlobalClass(env, "android/graphics/Paint");
    classes.canvas = FindGlobalClass(env, "android/graphics/Canvas");
    classes.bitmap = FindGlobalClass(env, "android/graphics/Bitmap");
    classes.bitmapConfig = FindGlobalClass(env, "android/graphics/Bitmap$Config");
    classes.typeface = FindGlobalClass(env, "android/graphics/Typeface");
    classes.bitmapFactory = FindGlobalClass(env, "android/graphics/BitmapFactory");
    classes.bitmapFactoryOptions = FindGlobalClass(env, "android/graphics/BitmapFactory$Options");
    classes.resources = FindGlobalClass(env, "android/content/res/Resources");
    classes.drawable = FindGlobalClass(env, "android/graphics/drawable/Drawable");
    classes.bitmapDrawable = FindGlobalClass(env, "android/graphics/drawable/BitmapDrawable");
    classes.fontMetrics = FindGlobalClass(env, "android/graphics/Paint$FontMetrics");

    classes.paintCtor = Method(env, classes.paint, "<init>", "()V");
    classes.setTypeface = Method(env, classes.paint, "setTypeface", "(Landroid/graphics/Typeface;)Landroid/graphics/Typeface;");
    classes.setTextSize = Method(env, classes.paint, "setTextSize", "(F)V");
    classes.setAntiAlias = Method(env, classes.paint, "setAntiAlias", "(Z)V");
    classes.setSubpixel = Method(env, classes.paint, "setSubpixel", "(Z)V");
    classes.setColor = Method(env, classes.paint, "setColor", "(I)V");
    classes.measureText = Method(env, classes.paint, "measureText", "(Ljava/lang/String;)F");
    classes.getFontMetrics = Method(env, classes.paint, "getFontMetrics", "()Landroid/graphics/Paint$FontMetrics;");

    classes.canvasCtor = Method(env, classes.canvas, "<init>", "(Landroid/graphics/Bitmap;)V");
    classes.canvasSave = Method(env, classes.canvas, "save", "()I");
    classes.canvasRestore = Method(env, classes.canvas, "restore", "()V");
    classes.canvasClipRect = Method(env, classes.canvas, "clipRect", "(IIII)Z");
    classes.canvasDrawText = Method(env, classes.canvas, "drawText",
                                    "(Ljava/lang/String;FFLandroid/graphics/Paint;)V");

    classes.bitmapCreate = StaticMethod(env, classes.bitmap, "createBitmap",
                                        "(IILandroid/graphics/Bitmap$Config;)Landroid/graphics/Bitmap;");
    classes.bitmapEraseColor = Method(env, classes.bitmap, "eraseColor", "(I)V");
    classes.bitmapGetPixels = Method(env, classes.bitmap, "getPixels", "([IIIIIII)V");
    classes.bitmapGetWidth = Method(env, classes.bitmap, "getWidth", "()I");
    classes.bitmapGetHeight = Method(env, classes.bitmap, "getHeight", "()I");

    classes.typefaceCreate = StaticMethod(env, classes.typeface, "create",
                                          "(Ljava/lang/String;I)Landroid/graphics/Typeface;");
    classes.typefaceCreateFromFile = StaticMethod(env, classes.typeface, "createFromFile",
                                                  "(Ljava/lang/String;)Landroid/graphics/Typeface;");

    classes.decodeByteArray = StaticMethod(env, classes.bitmapFactory, "decodeByteArray",
                                           "([BII)Landroid/graphics/Bitmap;");
    classes.decodeResource = StaticMethod(env, classes.bitmapFactory, "decodeResource",
                                          "(Landroid/content/res/Resources;ILandroid/graphics/BitmapFactory$Options;)"
                                          "Landroid/graphics/Bitmap;");
    classes.optionsCtor = Method(env, classes.bitmapFactoryOptions, "<init>", "()V");

    classes.resourcesGetIdentifier = Method(env, classes.resources, "getIdentifier",
                                            "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)I");
    classes.resourcesGetDrawable = Method(env, classes.resources, "getDrawable",
                                          "(I)Landroid/graphics/drawable/Drawable;");
    classes.drawableGetBitmap = Method(env, classes.bitmapDrawable, "getBitmap", "()Landroid/graphics/Bitmap;");

    classes.configArgb8888 = env->GetStaticFieldID(classes.bitmapConfig, "ARGB_8888", "Landroid/graphics/Bitmap$Config;");
    if (classes.configArgb8888 == nullptr) {
        ClearException(env);
    }
    classes.metricsAscent = Field(env, classes.fontMetrics, "ascent", "F");
    classes.metricsDescent = Field(env, classes.fontMetrics, "descent", "F");
    classes.metricsTop = Field(env, classes.fontMetrics, "top", "F");
    classes.metricsBottom = Field(env, classes.fontMetrics, "bottom", "F");
    classes.metricsLeading = Field(env, classes.fontMetrics, "leading", "F");
    classes.optionsInScaled = Field(env, classes.bitmapFactoryOptions, "inScaled", "Z");

    const bool ready = classes.paint != nullptr && classes.canvas != nullptr && classes.bitmap != nullptr &&
                       classes.typeface != nullptr && classes.paintCtor != nullptr && classes.canvasCtor != nullptr &&
                       classes.bitmapCreate != nullptr && classes.configArgb8888 != nullptr &&
                       classes.measureText != nullptr && classes.getFontMetrics != nullptr;
    if (!ready) {
        log::Error("panel JNI class cache incomplete; text rendering disabled");
        return false;
    }

    jobject paint = env->NewObject(classes.paint, classes.paintCtor);
    if (paint == nullptr) {
        ClearException(env);
        log::Error("failed to allocate Paint");
        return false;
    }
    g_paint = env->NewGlobalRef(paint);
    env->DeleteLocalRef(paint);
    env->CallVoidMethod(g_paint, classes.setAntiAlias, JNI_TRUE);
    env->CallVoidMethod(g_paint, classes.setSubpixel, JNI_TRUE);
    env->CallVoidMethod(g_paint, classes.setColor, static_cast<jint>(0xFFFFFFFF));
    ClearException(env);

    jobject config = env->GetStaticObjectField(classes.bitmapConfig, classes.configArgb8888);
    jobject bitmap = env->CallStaticObjectMethod(classes.bitmap, classes.bitmapCreate, kScratchWidth, kScratchHeight,
                                                 config);
    if (config != nullptr) {
        env->DeleteLocalRef(config);
    }
    if (bitmap == nullptr) {
        ClearException(env);
        log::Error("failed to allocate scratch bitmap");
        return false;
    }
    g_scratchBitmap = env->NewGlobalRef(bitmap);
    jobject canvas = env->NewObject(classes.canvas, classes.canvasCtor, bitmap);
    env->DeleteLocalRef(bitmap);
    if (canvas == nullptr) {
        ClearException(env);
        log::Error("failed to allocate scratch canvas");
        return false;
    }
    g_scratchCanvas = env->NewGlobalRef(canvas);
    env->DeleteLocalRef(canvas);

    jintArray pixels = env->NewIntArray(kScratchWidth * kScratchHeight);
    if (pixels == nullptr) {
        ClearException(env);
        log::Error("failed to allocate scratch pixel buffer");
        return false;
    }
    g_scratchPixels = static_cast<jintArray>(env->NewGlobalRef(pixels));
    env->DeleteLocalRef(pixels);
    g_pixelBuffer.resize(static_cast<std::size_t>(kScratchWidth) * static_cast<std::size_t>(kScratchHeight));

    g_classesReady = true;
    return true;
}

void ConfigurePaint(JNIEnv *env, int fontHandle, float sizePx) {
    if (fontHandle > 0 && static_cast<std::size_t>(fontHandle) <= g_fonts.size()) {
        env->CallObjectMethod(g_paint, g_classes.setTypeface, g_fonts[static_cast<std::size_t>(fontHandle) - 1].typeface);
    }
    env->CallVoidMethod(g_paint, g_classes.setTextSize, sizePx);
    ClearException(env);
}

jstring MakeString(JNIEnv *env, std::string_view text) {
    const std::string sanitized = SanitizeUtf8(text);
    return env->NewStringUTF(sanitized.c_str());
}

bool ReadBitmapPixels(JNIEnv *env, jobject bitmap, int width, int height, std::vector<std::uint8_t> *rgba) {
    if (bitmap == nullptr || width <= 0 || height <= 0) {
        return false;
    }
    const std::size_t count = static_cast<std::size_t>(width) * static_cast<std::size_t>(height);
    jintArray pixels = env->NewIntArray(static_cast<jsize>(count));
    if (pixels == nullptr) {
        ClearException(env);
        return false;
    }
    env->CallVoidMethod(bitmap, g_classes.bitmapGetPixels, pixels, 0, width, 0, 0, width, height);
    if (env->ExceptionCheck() != JNI_FALSE) {
        env->ExceptionClear();
        env->DeleteLocalRef(pixels);
        return false;
    }
    std::vector<jint> buffer(count);
    env->GetIntArrayRegion(pixels, 0, static_cast<jsize>(count), buffer.data());
    env->DeleteLocalRef(pixels);
    if (env->ExceptionCheck() != JNI_FALSE) {
        env->ExceptionClear();
        return false;
    }
    rgba->resize(count * 4);
    for (std::size_t index = 0; index < count; ++index) {
        const std::uint32_t pixel = static_cast<std::uint32_t>(buffer[index]);
        (*rgba)[index * 4 + 0] = static_cast<std::uint8_t>((pixel >> 16) & 0xFFu);
        (*rgba)[index * 4 + 1] = static_cast<std::uint8_t>((pixel >> 8) & 0xFFu);
        (*rgba)[index * 4 + 2] = static_cast<std::uint8_t>(pixel & 0xFFu);
        (*rgba)[index * 4 + 3] = static_cast<std::uint8_t>((pixel >> 24) & 0xFFu);
    }
    return true;
}

} // namespace

void Jni::SetJavaVm(JavaVM *vm) {
    std::lock_guard<std::mutex> lock(g_mutex);
    g_vm = vm;
}

void Jni::SetActivity(JNIEnv *env, jobject activity) {
    std::lock_guard<std::mutex> lock(g_mutex);
    if (g_activity != nullptr) {
        env->DeleteGlobalRef(g_activity);
        g_activity = nullptr;
    }
    if (activity != nullptr) {
        g_activity = env->NewGlobalRef(activity);
    }
}

void Jni::ClearActivity() {
    std::lock_guard<std::mutex> lock(g_mutex);
    if (g_activity != nullptr && g_vm != nullptr) {
        JNIEnv *env = nullptr;
        if (g_vm->GetEnv(reinterpret_cast<void **>(&env), JNI_VERSION_1_6) == JNI_OK && env != nullptr) {
            env->DeleteGlobalRef(g_activity);
        }
    }
    g_activity = nullptr;
}

void Jni::Shutdown() {
    std::lock_guard<std::mutex> lock(g_mutex);
    JNIEnv *env = nullptr;
    if (g_vm == nullptr || g_vm->GetEnv(reinterpret_cast<void **>(&env), JNI_VERSION_1_6) != JNI_OK || env == nullptr) {
        g_classesReady = false;
        g_paint = nullptr;
        g_scratchBitmap = nullptr;
        g_scratchCanvas = nullptr;
        g_scratchPixels = nullptr;
        g_fonts.clear();
        g_metrics.clear();
        g_fontFiles.clear();
        g_activity = nullptr;
        return;
    }
    for (FontEntry &entry : g_fonts) {
        if (entry.typeface != nullptr) {
            env->DeleteGlobalRef(entry.typeface);
        }
    }
    g_fonts.clear();
    g_metrics.clear();
    g_fontFiles.clear();
    if (g_scratchPixels != nullptr) {
        env->DeleteGlobalRef(g_scratchPixels);
        g_scratchPixels = nullptr;
    }
    if (g_scratchCanvas != nullptr) {
        env->DeleteGlobalRef(g_scratchCanvas);
        g_scratchCanvas = nullptr;
    }
    if (g_scratchBitmap != nullptr) {
        env->DeleteGlobalRef(g_scratchBitmap);
        g_scratchBitmap = nullptr;
    }
    if (g_paint != nullptr) {
        env->DeleteGlobalRef(g_paint);
        g_paint = nullptr;
    }
    ClassCache &classes = g_classes;
    const jclass owned[] = {classes.paint,         classes.canvas,   classes.bitmap,  classes.bitmapConfig,
                            classes.typeface,      classes.bitmapFactory, classes.bitmapFactoryOptions,
                            classes.resources,     classes.drawable, classes.bitmapDrawable, classes.fontMetrics};
    for (jclass item : owned) {
        if (item != nullptr) {
            env->DeleteGlobalRef(item);
        }
    }
    g_classes = ClassCache{};
    g_classesReady = false;
    if (g_activity != nullptr) {
        env->DeleteGlobalRef(g_activity);
        g_activity = nullptr;
    }
}

JNIEnv *Jni::Env() {
    thread_local JNIEnv *cached = nullptr;
    if (cached != nullptr) {
        return cached;
    }
    JavaVM *vm = nullptr;
    {
        std::lock_guard<std::mutex> lock(g_mutex);
        vm = g_vm;
    }
    if (vm == nullptr) {
        return nullptr;
    }
    JNIEnv *env = nullptr;
    const jint status = vm->GetEnv(reinterpret_cast<void **>(&env), JNI_VERSION_1_6);
    if (status == JNI_OK && env != nullptr) {
        cached = env;
        return env;
    }
    if (status == JNI_EDETACHED) {
        if (vm->AttachCurrentThreadAsDaemon(&env, nullptr) == JNI_OK && env != nullptr) {
            cached = env;
            return env;
        }
    }
    return nullptr;
}

int Jni::FontHandle(const std::string &fontId, int weight) {
    JNIEnv *env = Env();
    if (env == nullptr) {
        return 0;
    }
    std::lock_guard<std::mutex> lock(g_mutex);
    if (!EnsureClasses(env)) {
        return 0;
    }
    const char *family = "sans-serif";
    if (weight >= 700) {
        family = "sans-serif-bold";
    } else if (weight >= 500) {
        family = "sans-serif-medium";
    }
    std::string key = std::string("system:") + family;
    std::string path;
    if (!fontId.empty()) {
        const auto entry = g_fontFiles.find(fontId);
        if (entry == g_fontFiles.end()) {
            log::Warn("font id %s has no registered file", fontId.c_str());
            return 0;
        }
        path = entry->second;
        key = "mod:" + fontId;
    }
    for (std::size_t index = 0; index < g_fonts.size(); ++index) {
        if (g_fonts[index].key == key) {
            return static_cast<int>(index) + 1;
        }
    }

    jobject typeface = nullptr;
    if (path.empty()) {
        jstring name = env->NewStringUTF(family);
        typeface = env->CallStaticObjectMethod(g_classes.typeface, g_classes.typefaceCreate, name, 0);
        if (name != nullptr) {
            env->DeleteLocalRef(name);
        }
    } else {
        jstring file = env->NewStringUTF(path.c_str());
        typeface = env->CallStaticObjectMethod(g_classes.typeface, g_classes.typefaceCreateFromFile, file);
        if (file != nullptr) {
            env->DeleteLocalRef(file);
        }
    }
    if (env->ExceptionCheck() != JNI_FALSE) {
        env->ExceptionClear();
        typeface = nullptr;
    }
    if (typeface == nullptr) {
        log::Warn("typeface unavailable for %s", key.c_str());
        return 0;
    }
    FontEntry entry;
    entry.key = key;
    entry.typeface = env->NewGlobalRef(typeface);
    env->DeleteLocalRef(typeface);
    g_fonts.push_back(entry);
    return static_cast<int>(g_fonts.size());
}

void Jni::RegisterFontFile(const std::string &fontId, const std::string &path) {
    if (fontId.empty() || path.empty()) {
        return;
    }
    std::lock_guard<std::mutex> lock(g_mutex);
    g_fontFiles[fontId] = path;
}

bool Jni::LoadTypefaceFromFile(const std::string &path, int *handle) {
    if (handle == nullptr) {
        return false;
    }
    JNIEnv *env = Env();
    if (env == nullptr) {
        return false;
    }
    std::lock_guard<std::mutex> lock(g_mutex);
    if (!EnsureClasses(env)) {
        return false;
    }
    jstring file = env->NewStringUTF(path.c_str());
    jobject typeface = env->CallStaticObjectMethod(g_classes.typeface, g_classes.typefaceCreateFromFile, file);
    if (file != nullptr) {
        env->DeleteLocalRef(file);
    }
    if (env->ExceptionCheck() != JNI_FALSE) {
        env->ExceptionClear();
        typeface = nullptr;
    }
    if (typeface == nullptr) {
        return false;
    }
    FontEntry entry;
    entry.key = "file:" + path;
    entry.typeface = env->NewGlobalRef(typeface);
    env->DeleteLocalRef(typeface);
    g_fonts.push_back(entry);
    *handle = static_cast<int>(g_fonts.size());
    return true;
}

bool Jni::FontMetrics(int fontHandle, float sizePx, TextMetrics *metrics) {
    if (metrics == nullptr) {
        return false;
    }
    JNIEnv *env = Env();
    if (env == nullptr) {
        return false;
    }
    std::lock_guard<std::mutex> lock(g_mutex);
    if (!EnsureClasses(env)) {
        return false;
    }
    const MetricsKey key{fontHandle, static_cast<int>(sizePx + 0.5f)};
    const auto cached = g_metrics.find(key);
    if (cached != g_metrics.end()) {
        *metrics = cached->second;
        return true;
    }
    ConfigurePaint(env, fontHandle, sizePx);
    jobject fontMetrics = env->CallObjectMethod(g_paint, g_classes.getFontMetrics);
    if (env->ExceptionCheck() != JNI_FALSE || fontMetrics == nullptr) {
        env->ExceptionClear();
        return false;
    }
    TextMetrics result;
    result.ascent = env->GetFloatField(fontMetrics, g_classes.metricsAscent);
    result.descent = env->GetFloatField(fontMetrics, g_classes.metricsDescent);
    result.top = env->GetFloatField(fontMetrics, g_classes.metricsTop);
    result.bottom = env->GetFloatField(fontMetrics, g_classes.metricsBottom);
    result.leading = env->GetFloatField(fontMetrics, g_classes.metricsLeading);
    env->DeleteLocalRef(fontMetrics);
    if (env->ExceptionCheck() != JNI_FALSE) {
        env->ExceptionClear();
        return false;
    }
    g_metrics[key] = result;
    *metrics = result;
    return true;
}

bool Jni::MeasureText(int fontHandle, float sizePx, std::string_view text, float *advance) {
    if (advance == nullptr) {
        return false;
    }
    JNIEnv *env = Env();
    if (env == nullptr) {
        return false;
    }
    std::lock_guard<std::mutex> lock(g_mutex);
    if (!EnsureClasses(env)) {
        return false;
    }
    ConfigurePaint(env, fontHandle, sizePx);
    jstring value = MakeString(env, text);
    if (value == nullptr) {
        ClearException(env);
        return false;
    }
    const jfloat measured = env->CallFloatMethod(g_paint, g_classes.measureText, value);
    env->DeleteLocalRef(value);
    if (env->ExceptionCheck() != JNI_FALSE) {
        env->ExceptionClear();
        return false;
    }
    *advance = static_cast<float>(measured);
    return true;
}

bool Jni::RasterizeText(int fontHandle, float sizePx, std::string_view text, std::vector<std::uint8_t> *alpha, int *width,
                        int *height, TextMetrics *metrics) {
    if (alpha == nullptr || width == nullptr || height == nullptr) {
        return false;
    }
    JNIEnv *env = Env();
    if (env == nullptr) {
        return false;
    }
    std::lock_guard<std::mutex> lock(g_mutex);
    if (!EnsureClasses(env)) {
        return false;
    }
    TextMetrics localMetrics;
    {
        const MetricsKey key{fontHandle, static_cast<int>(sizePx + 0.5f)};
        const auto cached = g_metrics.find(key);
        if (cached != g_metrics.end()) {
            localMetrics = cached->second;
        } else {
            ConfigurePaint(env, fontHandle, sizePx);
            jobject fontMetrics = env->CallObjectMethod(g_paint, g_classes.getFontMetrics);
            if (env->ExceptionCheck() != JNI_FALSE || fontMetrics == nullptr) {
                env->ExceptionClear();
                return false;
            }
            localMetrics.ascent = env->GetFloatField(fontMetrics, g_classes.metricsAscent);
            localMetrics.descent = env->GetFloatField(fontMetrics, g_classes.metricsDescent);
            localMetrics.top = env->GetFloatField(fontMetrics, g_classes.metricsTop);
            localMetrics.bottom = env->GetFloatField(fontMetrics, g_classes.metricsBottom);
            localMetrics.leading = env->GetFloatField(fontMetrics, g_classes.metricsLeading);
            env->DeleteLocalRef(fontMetrics);
            if (env->ExceptionCheck() != JNI_FALSE) {
                env->ExceptionClear();
                return false;
            }
            g_metrics[key] = localMetrics;
        }
    }

    ConfigurePaint(env, fontHandle, sizePx);
    jstring value = MakeString(env, text);
    if (value == nullptr) {
        ClearException(env);
        return false;
    }
    const jfloat measured = env->CallFloatMethod(g_paint, g_classes.measureText, value);
    if (env->ExceptionCheck() != JNI_FALSE) {
        env->ExceptionClear();
        env->DeleteLocalRef(value);
        return false;
    }
    localMetrics.advance = static_cast<float>(measured);

    constexpr int kPadding = 2;
    const int textWidth = static_cast<int>(localMetrics.advance + 0.5f);
    const int textHeight = static_cast<int>(localMetrics.descent - localMetrics.ascent + 0.5f);
    const int bitmapWidth = textWidth + kPadding * 2;
    const int bitmapHeight = textHeight + kPadding * 2;
    if (bitmapWidth <= 0 || bitmapHeight <= 0 || bitmapWidth > kScratchWidth || bitmapHeight > kScratchHeight) {
        env->DeleteLocalRef(value);
        return false;
    }

    env->CallVoidMethod(g_scratchBitmap, g_classes.bitmapEraseColor, static_cast<jint>(0));
    env->CallIntMethod(g_scratchCanvas, g_classes.canvasSave);
    env->CallBooleanMethod(g_scratchCanvas, g_classes.canvasClipRect, 0, 0, bitmapWidth, bitmapHeight);
    const float baseline = static_cast<float>(kPadding) - localMetrics.ascent;
    env->CallVoidMethod(g_scratchCanvas, g_classes.canvasDrawText, value, static_cast<jfloat>(kPadding),
                        static_cast<jfloat>(baseline), g_paint);
    env->CallVoidMethod(g_scratchCanvas, g_classes.canvasRestore);
    env->DeleteLocalRef(value);
    if (env->ExceptionCheck() != JNI_FALSE) {
        env->ExceptionClear();
        return false;
    }

    const jsize count = static_cast<jsize>(bitmapWidth) * static_cast<jsize>(bitmapHeight);
    env->CallVoidMethod(g_scratchBitmap, g_classes.bitmapGetPixels, g_scratchPixels, 0, bitmapWidth, 0, 0, bitmapWidth,
                        bitmapHeight);
    if (env->ExceptionCheck() != JNI_FALSE) {
        env->ExceptionClear();
        return false;
    }
    env->GetIntArrayRegion(g_scratchPixels, 0, count, g_pixelBuffer.data());
    if (env->ExceptionCheck() != JNI_FALSE) {
        env->ExceptionClear();
        return false;
    }

    alpha->resize(static_cast<std::size_t>(count));
    for (jsize index = 0; index < count; ++index) {
        (*alpha)[static_cast<std::size_t>(index)] =
            static_cast<std::uint8_t>((static_cast<std::uint32_t>(g_pixelBuffer[static_cast<std::size_t>(index)]) >> 24) &
                                      0xFFu);
    }

    *width = bitmapWidth;
    *height = bitmapHeight;
    if (metrics != nullptr) {
        *metrics = localMetrics;
    }
    return true;
}

bool Jni::DecodeImage(const std::uint8_t *data, std::size_t size, std::vector<std::uint8_t> *rgba, int *width,
                      int *height) {
    if (data == nullptr || size == 0 || rgba == nullptr || width == nullptr || height == nullptr) {
        return false;
    }
    JNIEnv *env = Env();
    if (env == nullptr) {
        return false;
    }
    std::lock_guard<std::mutex> lock(g_mutex);
    if (!EnsureClasses(env)) {
        return false;
    }
    jbyteArray bytes = env->NewByteArray(static_cast<jsize>(size));
    if (bytes == nullptr) {
        ClearException(env);
        return false;
    }
    env->SetByteArrayRegion(bytes, 0, static_cast<jsize>(size), reinterpret_cast<const jbyte *>(data));
    jobject bitmap = env->CallStaticObjectMethod(g_classes.bitmapFactory, g_classes.decodeByteArray, bytes, 0,
                                                 static_cast<jint>(size));
    env->DeleteLocalRef(bytes);
    if (env->ExceptionCheck() != JNI_FALSE) {
        env->ExceptionClear();
        bitmap = nullptr;
    }
    if (bitmap == nullptr) {
        return false;
    }
    const jint bitmapWidth = env->CallIntMethod(bitmap, g_classes.bitmapGetWidth);
    const jint bitmapHeight = env->CallIntMethod(bitmap, g_classes.bitmapGetHeight);
    if (env->ExceptionCheck() != JNI_FALSE) {
        env->ExceptionClear();
        env->DeleteLocalRef(bitmap);
        return false;
    }
    const bool ok = ReadBitmapPixels(env, bitmap, static_cast<int>(bitmapWidth), static_cast<int>(bitmapHeight), rgba);
    env->DeleteLocalRef(bitmap);
    if (!ok) {
        return false;
    }
    *width = static_cast<int>(bitmapWidth);
    *height = static_cast<int>(bitmapHeight);
    return true;
}

bool Jni::DecodeResource(const std::string &name, std::vector<std::uint8_t> *rgba, int *width, int *height) {
    if (name.empty() || rgba == nullptr || width == nullptr || height == nullptr) {
        return false;
    }
    JNIEnv *env = Env();
    if (env == nullptr) {
        return false;
    }
    std::lock_guard<std::mutex> lock(g_mutex);
    if (!EnsureClasses(env) || g_activity == nullptr) {
        return false;
    }
    jclass activityClass = env->GetObjectClass(g_activity);
    if (activityClass == nullptr) {
        ClearException(env);
        return false;
    }
    g_classes.contextGetResources = Method(env, activityClass, "getResources", "()Landroid/content/res/Resources;");
    g_classes.contextGetPackageName = Method(env, activityClass, "getPackageName", "()Ljava/lang/String;");
    if (g_classes.contextGetResources == nullptr || g_classes.contextGetPackageName == nullptr) {
        env->DeleteLocalRef(activityClass);
        return false;
    }
    jobject resources = env->CallObjectMethod(g_activity, g_classes.contextGetResources);
    jstring packageName = static_cast<jstring>(env->CallObjectMethod(g_activity, g_classes.contextGetPackageName));
    jstring drawableName = env->NewStringUTF(name.c_str());
    jstring drawableType = env->NewStringUTF("drawable");
    if (resources == nullptr || packageName == nullptr || drawableName == nullptr || drawableType == nullptr) {
        ClearException(env);
        env->DeleteLocalRef(activityClass);
        return false;
    }
    const jint identifier = env->CallIntMethod(resources, g_classes.resourcesGetIdentifier, drawableName, drawableType,
                                               packageName);
    env->DeleteLocalRef(drawableName);
    env->DeleteLocalRef(drawableType);
    env->DeleteLocalRef(packageName);
    if (env->ExceptionCheck() != JNI_FALSE) {
        env->ExceptionClear();
        env->DeleteLocalRef(resources);
        env->DeleteLocalRef(activityClass);
        return false;
    }
    if (identifier == 0) {
        env->DeleteLocalRef(resources);
        env->DeleteLocalRef(activityClass);
        return false;
    }

    jobject options = env->NewObject(g_classes.bitmapFactoryOptions, g_classes.optionsCtor);
    if (options != nullptr) {
        env->SetBooleanField(options, g_classes.optionsInScaled, JNI_FALSE);
    }
    jobject bitmap = env->CallStaticObjectMethod(g_classes.bitmapFactory, g_classes.decodeResource, resources, identifier,
                                                 options);
    if (options != nullptr) {
        env->DeleteLocalRef(options);
    }
    if (env->ExceptionCheck() != JNI_FALSE) {
        env->ExceptionClear();
        bitmap = nullptr;
    }

    if (bitmap == nullptr) {
        jobject drawable = env->CallObjectMethod(resources, g_classes.resourcesGetDrawable, identifier);
        if (env->ExceptionCheck() != JNI_FALSE) {
            env->ExceptionClear();
            drawable = nullptr;
        }
        if (drawable != nullptr && env->IsInstanceOf(drawable, g_classes.bitmapDrawable) != JNI_FALSE) {
            bitmap = env->CallObjectMethod(drawable, g_classes.drawableGetBitmap);
            if (env->ExceptionCheck() != JNI_FALSE) {
                env->ExceptionClear();
                bitmap = nullptr;
            }
        }
        if (drawable != nullptr) {
            env->DeleteLocalRef(drawable);
        }
    }
    env->DeleteLocalRef(resources);
    env->DeleteLocalRef(activityClass);

    if (bitmap == nullptr) {
        return false;
    }
    const jint bitmapWidth = env->CallIntMethod(bitmap, g_classes.bitmapGetWidth);
    const jint bitmapHeight = env->CallIntMethod(bitmap, g_classes.bitmapGetHeight);
    if (env->ExceptionCheck() != JNI_FALSE) {
        env->ExceptionClear();
        env->DeleteLocalRef(bitmap);
        return false;
    }
    const bool ok = ReadBitmapPixels(env, bitmap, static_cast<int>(bitmapWidth), static_cast<int>(bitmapHeight), rgba);
    env->DeleteLocalRef(bitmap);
    if (!ok) {
        return false;
    }
    *width = static_cast<int>(bitmapWidth);
    *height = static_cast<int>(bitmapHeight);
    return true;
}

} // namespace copper::panel
