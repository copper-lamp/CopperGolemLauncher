// Panel theme tokens implementation.

#include "PanelTheme.h"

#include <algorithm>

namespace copper::panel {

namespace {

constexpr PaletteInfo kPalettes[] = {
    {"graphite", "石墨", 0xFF737380u, 0xFF15161Au, 0xFFF4F5F7u},
    {"midnight", "午夜", 0xFF5B7CFAu, 0xFF101425u, 0xFFEFF2FBu},
    {"ocean", "海洋", 0xFF18B1CFu, 0xFF0E1A20u, 0xFFEDF6F9u},
    {"forest", "森林", 0xFF3FA66Bu, 0xFF101A15u, 0xFFEFF6F1u},
    {"amethyst", "紫晶", 0xFF9254ECu, 0xFF171224u, 0xFFF4EFFBu},
    {"rose", "玫瑰", 0xFFF05F88u, 0xFF1F1218u, 0xFFFBEFF2u},
    {"ember", "余烬", 0xFFE06A3Cu, 0xFF1E1410u, 0xFFFBF1ECu},
    {"sandstone", "砂岩", 0xFFD3A64Cu, 0xFF1C1810u, 0xFFFAF4E9u},
    {"monokai", "Monokai", 0xFFA6E22Eu, 0xFF1B1D16u, 0xFFF6F7EEu},
};

Color WithAlpha(const Color &color, float alpha) { return color.WithAlpha(alpha); }

Color OnAccentFor(const Color &accent) { return Luma(accent) > 0.62f ? Color{0.07f, 0.08f, 0.10f, 1.0f} : Color{1.0f, 1.0f, 1.0f, 1.0f}; }

void FillCommon(Tokens &tokens, const Color &accent) {
    tokens.positive = Color::FromArgb(0xFF4AE0A0u);
    tokens.negative = Color::FromArgb(0xFFF0556Au);
    tokens.warning = Color::FromArgb(0xFFF5B83Du);
    tokens.accent = accent;
    tokens.onAccent = OnAccentFor(accent);
}

} // namespace

const PaletteInfo &Theme::PaletteAt(int index) {
    const int count = static_cast<int>(sizeof(kPalettes) / sizeof(kPalettes[0]));
    const int clamped = std::clamp(index, 0, count - 1);
    return kPalettes[clamped];
}

int Theme::PaletteCount() { return static_cast<int>(sizeof(kPalettes) / sizeof(kPalettes[0])); }

void Theme::Update(const PanelPrefs &prefs, bool systemDark, float luma) {
    const PaletteInfo &palette = PaletteAt(prefs.palette);
    const Color accent = prefs.accentSource == 1 ? Color::FromArgb(prefs.customAccent) : Color::FromArgb(palette.accent);
    const Color darkBase = Color::FromArgb(palette.darkBase);
    const Color lightBase = Color::FromArgb(palette.lightBase);

    mRadius = static_cast<float>(prefs.radius);
    mElementRadius = static_cast<float>(prefs.elementRadius);
    mTextScale = static_cast<float>(prefs.textScale) / 100.0f;

    if (luma >= 0.0f) {
        if (!mHasBackdropChoice) mBackdropLight = luma >= 0.51f;
        else if (luma >= 0.57f) mBackdropLight = true;
        else if (luma <= 0.45f) mBackdropLight = false;
        mHasBackdropChoice = true;
    } else {
        mHasBackdropChoice = false;
    }
    // 不再有明暗模式：文字黑白只由背景亮度决定。
    // 背景偏亮用深色字，偏暗用白色字；没有采样时退回系统明暗，避免闪烁。
    const bool light = mHasBackdropChoice ? mBackdropLight : !systemDark;
    (void)systemDark;
    mContentIsLight = light;

    // 背景亮度：100 不改变背景；越小越压深（暗色 tint），越大略微提亮。
    const float brightness = static_cast<float>(prefs.glassBrightness) / 100.0f;
    // 不透明度为 0 时完全不做背景采样（省掉模糊与折射），改用深灰实底。
    const bool opaqueFallback = prefs.glassOpacity <= 0;
    const float glassAlpha = static_cast<float>(prefs.glassOpacity) / 100.0f;
    const float dimAmount = brightness < 1.0f ? (1.0f - brightness) * 0.55f : 0.0f;
    // ---- content area.
    Tokens content;
    if (light) {
        content.onSurface = Color::FromArgb(0xFF16181Du);
        content.onSurfaceVariant = Color::FromArgb(0xFF343944u);
        content.onSurfaceDisabled = Color::FromArgb(0x6616181Du);
        content.surface = Color{0.0f, 0.0f, 0.0f, 0.045f};
        content.surfaceHover = Color{0.0f, 0.0f, 0.0f, 0.075f};
        content.surfacePressed = Color{0.0f, 0.0f, 0.0f, 0.12f};
        content.divider = Color{0.0f, 0.0f, 0.0f, 0.10f};
        content.glass.radius = mRadius;
        content.glass.tint = Color{1.0f, 1.0f, 1.0f, 0.05f};
        if (opaqueFallback) content.glass.tint = Color{0.16f, 0.17f, 0.19f, glassAlpha};
        content.glass.minLuma = 0.76f;
        content.glass.saturation = 1.0f;
        content.glass.frost = static_cast<float>(prefs.glassBlur) / 100.0f;
        content.glass.refraction = 10.0f;
        content.glass.bevel = 23.0f;
        content.glass.dispersion = 0.22f;
        content.glass.highlight = 0.8f;
        content.glass.fallback = WithAlpha(lightBase, 0.94f);
    } else {
        content.onSurface = Color::FromArgb(0xFFFFFFFFu);
        content.onSurfaceVariant = Color::FromArgb(0xFFCFD2D9u);
        content.onSurfaceDisabled = Color::FromArgb(0x66FFFFFFu);
        content.surface = Color{1.0f, 1.0f, 1.0f, 0.055f};
        content.surfaceHover = Color{1.0f, 1.0f, 1.0f, 0.09f};
        content.surfacePressed = Color{1.0f, 1.0f, 1.0f, 0.14f};
        content.divider = Color{1.0f, 1.0f, 1.0f, 0.10f};
        content.glass.radius = mRadius;
        content.glass.tint = Color{0.0f, 0.0f, 0.0f, dimAmount};
        if (opaqueFallback) content.glass.tint = Color{0.16f, 0.17f, 0.19f, 1.0f};
        content.glass.maxLuma = 0.30f;
        content.glass.saturation = 1.0f;
        content.glass.frost = static_cast<float>(prefs.glassBlur) / 100.0f;
        content.glass.refraction = 10.0f;
        content.glass.bevel = 23.0f;
        content.glass.dispersion = 0.25f;
        content.glass.highlight = 0.9f;
        content.glass.fallback = WithAlpha(darkBase, 0.92f);
    }
    FillCommon(content, accent);
    mContent = content;

    mShell = content;
    mShell.glass.frost *= 0.45f;
    mShell.glass.refraction *= 1.24f;
    mShell.glass.highlight *= 1.22f;
    mPopup = content;
    mPopup.glass.frost = 0.62f;
    mPopup.glass.refraction *= 0.72f;
    mPopup.glass.fallback.a = 0.98f;
}

} // namespace copper::panel
