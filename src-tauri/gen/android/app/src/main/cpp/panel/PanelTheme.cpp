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

void Theme::Update(const PanelPrefs &prefs, bool systemDark) {
    const PaletteInfo &palette = PaletteAt(prefs.palette);
    const Color accent = prefs.accentSource == 1 ? Color::FromArgb(prefs.customAccent) : Color::FromArgb(palette.accent);
    const Color darkBase = Color::FromArgb(palette.darkBase);
    const Color lightBase = Color::FromArgb(palette.lightBase);

    mRadius = static_cast<float>(prefs.radius);
    mElementRadius = static_cast<float>(prefs.elementRadius);
    mTextScale = static_cast<float>(prefs.textScale) / 100.0f;

    bool light = false;
    if (prefs.themeMode == 0) {
        light = !systemDark;
    } else if (prefs.themeMode == 2) {
        light = true;
    }
    mContentIsLight = light;

    // ---- outer shell: always light glass with dark ink.
    Tokens shell;
    shell.onSurface = Color::FromArgb(0xFF14161Bu);
    shell.onSurfaceVariant = Color::FromArgb(0xFF4A505Bu);
    shell.onSurfaceDisabled = Color::FromArgb(0x6614161Bu);
    shell.surface = Color{0.0f, 0.0f, 0.0f, 0.05f};
    shell.surfaceHover = Color{0.0f, 0.0f, 0.0f, 0.08f};
    shell.surfacePressed = Color{0.0f, 0.0f, 0.0f, 0.13f};
    shell.divider = Color{0.0f, 0.0f, 0.0f, 0.10f};
    FillCommon(shell, accent);
    shell.glass.radius = mRadius;
    shell.glass.tint = Color{1.0f, 1.0f, 1.0f, 0.46f};
    shell.glass.maxLuma = 0.92f;
    shell.glass.saturation = 1.15f;
    shell.glass.frost = 0.35f;
    shell.glass.refraction = 18.0f;
    shell.glass.bevel = 20.0f;
    shell.glass.dispersion = 0.22f;
    shell.glass.highlight = 1.0f;
    shell.glass.fallback = WithAlpha(lightBase, 0.90f);
    mShell = shell;

    // ---- content area.
    Tokens content;
    if (light) {
        content.onSurface = Color::FromArgb(0xFF16181Du);
        content.onSurfaceVariant = Color::FromArgb(0xFF5A606Bu);
        content.onSurfaceDisabled = Color::FromArgb(0x6616181Du);
        content.surface = Color{0.0f, 0.0f, 0.0f, 0.045f};
        content.surfaceHover = Color{0.0f, 0.0f, 0.0f, 0.075f};
        content.surfacePressed = Color{0.0f, 0.0f, 0.0f, 0.12f};
        content.divider = Color{0.0f, 0.0f, 0.0f, 0.10f};
        content.glass.radius = mRadius;
        content.glass.tint = Color{1.0f, 1.0f, 1.0f, 0.52f};
        content.glass.maxLuma = 0.96f;
        content.glass.saturation = 1.1f;
        content.glass.frost = 0.5f;
        content.glass.refraction = 14.0f;
        content.glass.bevel = 16.0f;
        content.glass.dispersion = 0.22f;
        content.glass.highlight = 0.8f;
        content.glass.fallback = WithAlpha(lightBase, 0.94f);
    } else {
        content.onSurface = Color::FromArgb(0xFFF2F3F5u);
        content.onSurfaceVariant = Color::FromArgb(0xFFA9AEB8u);
        content.onSurfaceDisabled = Color::FromArgb(0x66FFFFFFu);
        content.surface = Color{1.0f, 1.0f, 1.0f, 0.055f};
        content.surfaceHover = Color{1.0f, 1.0f, 1.0f, 0.09f};
        content.surfacePressed = Color{1.0f, 1.0f, 1.0f, 0.14f};
        content.divider = Color{1.0f, 1.0f, 1.0f, 0.10f};
        content.glass.radius = mRadius;
        content.glass.tint = WithAlpha(darkBase, 0.58f);
        content.glass.maxLuma = 0.42f;
        content.glass.saturation = 1.25f;
        content.glass.frost = 0.7f;
        content.glass.refraction = 14.0f;
        content.glass.bevel = 16.0f;
        content.glass.dispersion = 0.25f;
        content.glass.highlight = 0.9f;
        content.glass.fallback = WithAlpha(darkBase, 0.92f);
    }
    FillCommon(content, accent);
    mContent = content;

    // ---- popups always use dark glass so their text stays readable.
    Tokens popup;
    popup.onSurface = Color::FromArgb(0xFFF2F3F5u);
    popup.onSurfaceVariant = Color::FromArgb(0xFFA9AEB8u);
    popup.onSurfaceDisabled = Color::FromArgb(0x66FFFFFFu);
    popup.surface = Color{1.0f, 1.0f, 1.0f, 0.07f};
    popup.surfaceHover = Color{1.0f, 1.0f, 1.0f, 0.11f};
    popup.surfacePressed = Color{1.0f, 1.0f, 1.0f, 0.16f};
    popup.divider = Color{1.0f, 1.0f, 1.0f, 0.12f};
    FillCommon(popup, accent);
    popup.glass.radius = mRadius;
    popup.glass.tint = WithAlpha(darkBase, 0.74f);
    popup.glass.maxLuma = 0.36f;
    popup.glass.saturation = 1.2f;
    popup.glass.frost = 0.85f;
    popup.glass.refraction = 12.0f;
    popup.glass.bevel = 14.0f;
    popup.glass.dispersion = 0.2f;
    popup.glass.highlight = 1.0f;
    popup.glass.fallback = WithAlpha(darkBase, 0.96f);
    mPopup = popup;
}

} // namespace copper::panel
