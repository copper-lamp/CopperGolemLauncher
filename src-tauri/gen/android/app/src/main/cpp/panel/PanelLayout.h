// Geometry shared by native configuration layout and scroll input.
#pragma once

#include "PanelTypes.h"

namespace copper::panel {

// Mod overlays own their space. An obscured launcher entry has no draw or hit rect.
inline Rect VisibleFloatingEntry(Rect preferred, const std::vector<Rect> &modOverlays) {
    for (const Rect &overlay : modOverlays) {
        if (!overlay.Empty() && preferred.Intersects(overlay)) return {};
    }
    return preferred;
}

struct ConfigGrid {
    Rect body;
    float gap;
    float rowGap;
    bool twoColumns;
    float y = 0.0f;
    float pendingHeight = 0.0f;

    constexpr float ColumnWidth() const { return twoColumns ? (body.w - gap) * 0.5f : body.w; }

    constexpr Rect Place(float height, float extraHeight, bool fullWidth) {
        const bool spans = !twoColumns || fullWidth;
        if (spans && pendingHeight > 0.0f) {
            y += pendingHeight + rowGap;
            pendingHeight = 0.0f;
        }
        const bool right = !spans && pendingHeight > 0.0f;
        const float width = ColumnWidth();
        const Rect row{body.x + (right ? width + gap : 0.0f), y, spans ? body.w : width, height};
        const float extent = height + extraHeight;
        if (spans || right) {
            y += std::max(pendingHeight, extent) + rowGap;
            pendingHeight = 0.0f;
        } else {
            pendingHeight = extent;
        }
        return row;
    }

    constexpr float Height() const {
        return pendingHeight > 0.0f ? y + pendingHeight : std::max(0.0f, y - rowGap);
    }
};

struct ScrollLayout {
    Rect content;
    Rect gutter;
    Rect thumb;
    float travel = 0.0f;
    float maxOffset = 0.0f;
};

constexpr ScrollLayout LayoutScroll(const Rect &view, float density, float contentHeight, float offset) {
    ScrollLayout layout;
    const float gutterWidth = std::clamp(view.w, 0.0f, 14.0f * density);
    layout.content = {view.x, view.y, std::max(0.0f, view.w - gutterWidth), view.h};
    layout.gutter = {layout.content.Right(), view.y, gutterWidth, view.h};
    layout.maxOffset = std::max(0.0f, contentHeight - view.h);
    const float margin = 4.0f * density;
    const float track = view.h - margin * 2.0f;
    if (track <= 0.0f || layout.content.Empty() || layout.maxOffset <= 0.0f) return layout;
    const float height = std::clamp(track * (view.h / contentHeight), std::min(24.0f * density, track), track);
    layout.travel = track - height;
    const float ratio = std::clamp(offset / layout.maxOffset, 0.0f, 1.0f);
    layout.thumb = {view.Right() - 5.0f * density, view.y + margin + layout.travel * ratio, 3.0f * density, height};
    return layout;
}

} // namespace copper::panel
