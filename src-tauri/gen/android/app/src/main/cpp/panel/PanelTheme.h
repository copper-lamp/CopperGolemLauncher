// Panel theme tokens.
//
// The panel does not follow the launcher theme: it ships its own dark and light
// token tables and mixes them inside one frame (light outer shell, dark content
// area by default). Every component reads colours from here so a new widget can
// never drift from the rest of the panel.

#pragma once

#include <cstdint>

#include "PanelGlass.h"
#include "PanelPrefs.h"
#include "PanelTypes.h"

namespace copper::panel {

struct Tokens {
    Color onSurface;
    Color onSurfaceVariant;
    Color onSurfaceDisabled;
    /** Fill for cards that live inside a glass area. */
    Color surface;
    Color surfaceHover;
    Color surfacePressed;
    Color divider;
    Color positive;
    Color negative;
    Color warning;
    Color accent;
    Color onAccent;
    GlassStyle glass;
};

struct PaletteInfo {
    const char *id;
    const char *name;
    std::uint32_t accent;
    std::uint32_t darkBase;
    std::uint32_t lightBase;
};

class Theme {
public:
    /** Rebuilds the tokens from [prefs]; [systemDark] resolves `themeMode == 0`. */
    void Update(const PanelPrefs &prefs, bool systemDark);

    [[nodiscard]] const Tokens &Content() const { return mContent; }
    /** The outer shell always uses the light token table. */
    [[nodiscard]] const Tokens &Shell() const { return mShell; }
    [[nodiscard]] const Tokens &Popup() const { return mPopup; }
    [[nodiscard]] bool ContentIsLight() const { return mContentIsLight; }

    [[nodiscard]] float Radius() const { return mRadius; }
    [[nodiscard]] float ElementRadius() const { return mElementRadius; }
    [[nodiscard]] float TextScale() const { return mTextScale; }
    [[nodiscard]] Color Accent() const { return mContent.accent; }

    static const PaletteInfo &PaletteAt(int index);
    static int PaletteCount();

private:
    Tokens mContent;
    Tokens mShell;
    Tokens mPopup;
    bool mContentIsLight = false;
    float mRadius = 14.0f;
    float mElementRadius = 8.0f;
    float mTextScale = 1.0f;
};

} // namespace copper::panel
