"""The bottom nav bar and top bar stay put; only the content pane scrolls.

导航从左侧常驻栏改成贴底开始栏后，本条的语义不变：滚动只发生在内容区，导航
（现在是底栏）一步都不许动、也不许被内容盖住。The first version of this check
scrolled the window, so it reported success while the rail was actually sliding
under the top bar. It now scrolls the content pane, which is the region that
scrolls in this shell. The browser is ego (see AGENTS.md「浏览器自动化」),
skipped (not failed) when it is not installed.
"""
import pytest

from layout_browser import admin_token, measure, skip_without_browser

pytestmark = pytest.mark.db  # needs the served app plus a real browser

DEFAULT_PATHS = ["/board", "/progress", "/reports", "/settings"]
VIEWPORT = {"width": 1280, "height": 700}  # short enough that the content scrolls
SCROLL = "document.querySelector('.app-frame > main').scrollTop = 600"
PROBE = """(() => {
  const bar = document.querySelector('#statusbar');
  const main = document.querySelector('.app-frame > main');
  const top = document.querySelector('header.topbar');
  if (!bar || !main) return { error: 'missing shell elements' };
  const r = bar.getBoundingClientRect();
  const b = top ? top.getBoundingClientRect() : null;
  return {
    barTop: Math.round(r.top), barBottom: Math.round(r.bottom), barHeight: Math.round(r.height),
    barBottomGap: Math.round(window.innerHeight - r.bottom),
    topBarBottom: b ? Math.round(b.bottom) : null,
    viewport: window.innerHeight,
    mainScrollTop: Math.round(main.scrollTop),
    mainScrollable: main.scrollHeight - main.clientHeight,
    // 底栏整条都在视口里，且贴着下沿。
    barFullyVisible: Math.round(window.innerHeight - r.bottom) >= 0
      && Math.round(window.innerHeight - r.bottom) <= 1,
    barFixed: getComputedStyle(bar).position === 'fixed',
    // 顶栏是浮在帧上方的胶囊（有留白、40 高），这一点没变。
    barFloats: b ? (Math.abs(b.top - 20) <= 2 && Math.abs(b.height - 40) <= 2) : false,
    topBarScrolled: top ? top.classList.contains('is-scrolled') : false,
    topBarWidth: b ? Math.round(b.width) : null,
  };
})()"""


def test_layout_sticky_rail(site, tmp_path) -> None:
    skip_without_browser()
    report = measure(DEFAULT_PATHS, PROBE, viewport=VIEWPORT, scroll=SCROLL,
                     tmp_path=tmp_path, login="/login?token=" + admin_token())

    failures = []
    for path in DEFAULT_PATHS:
        data = report.get(path)
        if data is None:
            print("FAIL", path, "was not measured")
            failures.append(path)
            continue
        before, after = data.get("before", {}), data.get("afterScroll", {})
        if "error" in before:
            print("FAIL", path, before)
            failures.append(path)
            continue
        # 顶栏仍是浮在帧上方的胶囊；导航改成贴底的一条，滚动时底栏一步都不动。
        bar_ok = before["barFloats"] and after["barFloats"]
        nav_ok = (before["barFixed"] and after["barFixed"]
                  and before["barFullyVisible"] and after["barFullyVisible"])
        stays = (abs(after["barBottom"] - before["barBottom"]) <= 1
                 and abs(after["barTop"] - before["barTop"]) <= 1)
        if after["mainScrollable"] < 100:
            ok = nav_ok and stays and bar_ok
            print(("PASS " if ok else "FAIL ") +
                  f"{path:<12} no scroll needed; bar_visible={before['barFullyVisible']} "
                  f"fixed={before['barFixed']} bar_floats={before['barFloats']}")
        else:
            scrolled = after["mainScrollTop"] > 100
            ok = (stays and scrolled and nav_ok and bar_ok)
            print(("PASS " if ok else "FAIL ") +
                  f"{path:<12} content_scroll={before['mainScrollTop']}->{after['mainScrollTop']} "
                  f"bar_bottom={before['barBottom']}->{after['barBottom']} "
                  f"visible={after['barFullyVisible']} fixed={after['barFixed']} "
                  f"bar_floats={after['barFloats']}")
        if not ok:
            failures.append(path)
    assert not failures, f"the nav bar does not stay put on: {failures}"
