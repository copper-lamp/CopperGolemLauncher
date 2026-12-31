#include "PanelLayout.h"
#include <cassert>

using namespace copper::panel;

int main() {
    const Rect screen{0, 0, 320, 180};
    const Rect entry{50, 100, 40, 40};
    assert(VisibleFloatingEntry(entry, {entry}).Empty());
    assert(VisibleFloatingEntry(entry, {{80, 95, 48, 48}}).Empty());
    assert(VisibleFloatingEntry(entry, {screen}).Empty());
    assert(!VisibleFloatingEntry(entry, {{90, 100, 40, 40}, {70, 110, 0, 0}}).Empty());
    const Rect restored = VisibleFloatingEntry(entry, {});
    assert(restored.x == entry.x && restored.y == entry.y && restored.w == entry.w && restored.h == entry.h);

    ConfigGrid wide{{10, 20, 608, 200}, 8, 4, true};
    const auto left = wide.Place(40, 0, false);
    const auto right = wide.Place(60, 0, false);
    assert(left.w == 300 && left.y == right.y && right.x == left.Right() + 8);
    const auto expanded = wide.Place(40, 184, true);
    assert(expanded.x == 10 && expanded.w == 608 && expanded.y == 64);
    const auto tail = wide.Place(40, 0, false);
    assert(tail.y == 292 && wide.Height() == 332);
    const auto full = wide.Place(32, 0, true);
    assert(full.y == 336 && wide.Height() == 368);

    ConfigGrid narrow{{10, 20, 294, 200}, 8, 4, false};
    assert(narrow.Place(40, 0, false).w == 294);
    assert(narrow.Place(40, 0, false).y == 44 && narrow.Height() == 84);

    const Rect viewport{10, 20, 600, 200};
    const auto top = LayoutScroll(viewport, 1, 800, 0);
    const auto bottom = LayoutScroll(viewport, 1, 800, 9999);
    assert(!top.thumb.Intersects(top.content) && top.gutter.Contains(top.thumb.Center()));
    assert(top.thumb.y == 24 && bottom.thumb.Bottom() == 216);
    assert(LayoutScroll(viewport, 1, 100, 0).thumb.Empty());
    const auto tiny = LayoutScroll({0, 0, 100, 12}, 1, 100, 0);
    assert(tiny.thumb.y == 4 && tiny.thumb.h == 4);
    assert(LayoutScroll({0, 0, 100, 8}, 1, 100, 0).thumb.Empty());
}
