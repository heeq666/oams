"""Measure the running site in a real browser: is the nav a persistent bar?

导航从左侧常驻栏改成了贴底的开始栏：本条验的是「导航永远在那儿」这件事还在——
底栏贴底、拉满全宽、页面滚动时不移动，内容不再被左侧栏占掉一列。旧的左栏断言
换成底栏断言，语义（导航常驻、内容让位）保持不变。

设计口径：底栏在所有视口统一总高 44px、无上边线；内容区高度按 `100vh − 44px` 让位。窄屏只调整按钮布局，不改变底栏总高。

Layout is a claim about pixels, so it is checked in a real browser rather than by
reading the served HTML. The browser is ego (see AGENTS.md「浏览器自动化」),
skipped (not failed) when it is not installed, and the page list is measured while
signed in as the seeded administrator.
"""
import pytest

from layout_browser import admin_token, measure, skip_without_browser

pytestmark = pytest.mark.db  # needs the served app plus a real browser

DEFAULT_PATHS = ["/board", "/progress", "/reports", "/settings"]
MEASURE_JS = """(() => {
  const bar = document.querySelector('#statusbar');
  const main = document.querySelector('.app-frame > main');
  if (!bar || !main) return { hasBar: !!bar, hasMain: !!main };
  const r = bar.getBoundingClientRect();
  const m = main.getBoundingClientRect();
  const top = document.querySelector('header.topbar');
  const b = top ? top.getBoundingClientRect() : { top: 0, width: 0, height: 0 };
  const wide = window.innerWidth >= 761;
  const mainStyle = getComputedStyle(main);
  return {
    barLeft: Math.round(r.left), barRight: Math.round(r.right),
    barTop: Math.round(r.top), barBottom: Math.round(r.bottom),
    barHeight: Math.round(r.height), viewportHeight: window.innerHeight,
    barPosition: getComputedStyle(bar).position,
    // 底栏贴底拉满：左右到视口两边，下沿压着视口下沿。
    barPinnedBottom: Math.abs(r.bottom - window.innerHeight) <= 1,
    barFullWidth: Math.abs(r.width - window.innerWidth) <= 1,
    // 底栏总高与上边线在所有视口统一。
    barTall: Math.abs(Math.round(r.height) - 44) <= 1,
    barNoHairline: getComputedStyle(bar).borderTopWidth === '0px',
    barTop: Math.round(b.top), barWidth: Math.round(b.width),
    barFloatsOnTop: Math.round(b.top) >= 8 && Math.round(b.top) <= 28
      && Math.round(b.height) === 40,
    barWideAtRest: Math.round(b.width) >= window.innerWidth - 2,
    barScrolled: !!(top && top.classList.contains('is-scrolled')),
    // A short page has nothing to scroll, so the capsule legitimately stays at
    // rest: the narrowing is only asserted where the content is taller than the
    // frame.
    scrolls: (m.scrollHeight > m.clientHeight + 1)
      || (document.documentElement.scrollHeight > window.innerHeight + 1),
    // 内容区不再被左栏占一列：从视口最左边开始。
    mainLeft: Math.round(m.left),
    mainTopGap: Math.round(m.top - b.bottom),
    mainTopPadding: mainStyle.paddingTop,
    mainHeightMode: wide ? 'viewport-minus-statusbar' : 'document-flow',
    // ef101c5（≥761）：主区高度收到 100vh − 44、页底与底栏上沿齐平，
    // 页底与底栏上沿齐平（gap 0），不再靠 44px 内边距让位。
    mainHeight: Math.round(m.height),
    mainBottomGapToBar: Math.round(r.top - m.bottom),
    mainHeightMatchesViewportMinus44: Math.abs(Math.round(m.height) - (window.innerHeight - 44)) <= 1,
    mainBottomFlushToBar: Math.abs(r.top - m.bottom) <= 1,
    // 交接处（Figma 定稿 + 2026-11-19 老大把 40 收回规范最大档 26）：页面底边两角 26、
    // 左上角仍是 0；贴边那条暗带由 body::after 固定浮层扛（main 自己的 inset
    // 阴影绘在内容之下、会被页底白底内容块盖住，实测看不见）；底栏是白 70% 玻璃。
    mainBottomRadius: Math.round(parseFloat(getComputedStyle(main).borderBottomLeftRadius)),
    mainTopLeftRadius: Math.round(parseFloat(getComputedStyle(main).borderTopLeftRadius)),
    band: (() => {
      const s = getComputedStyle(document.body, '::after');
      return s.position === 'fixed' && s.pointerEvents === 'none'
        && Math.round(parseFloat(s.bottom)) === 44
        && Math.round(parseFloat(s.height)) === 26
        && Math.round(parseFloat(s.borderBottomLeftRadius)) === 26;
    })(),
    barGlass: (() => {
      const s = getComputedStyle(bar);
      const bf = s.backdropFilter || s.webkitBackdropFilter || '';
      return s.backgroundColor === 'rgba(255, 255, 255, 0.7)' && /blur[(]10px[)]/.test(bf);
    })(),
    // 开始按钮是底栏第一件东西：54×30 小胶囊，中心 x=34，与开始面板那列 44 圆
    // （left 12、圆心 34）在同一条竖线上。
    startBtn: (() => {
      const el = document.querySelector('#start-btn');
      if (!el) return null;
      const s = el.getBoundingClientRect();
      return Math.round(s.width) === 54 && Math.round(s.height) === 30
        && Math.round(s.x + s.width / 2) === 34;
    })(),
  };
})()"""


VIEWPORT = {"width": 1280, "height": 900}
# The shell scrolls the content column, not the window, so scroll whichever
# element actually owns the scrollbar before taking the second reading.
SCROLL = """document.querySelectorAll('.app-frame > main').forEach(function (m) {
  if (m.scrollHeight > m.clientHeight) m.scrollTop = 500;
});
window.scrollTo(0, 500);"""


def sign_in_path(token: str) -> str:
    """First navigation: exchange a session token for the cookie."""

    return "/login?token=" + token


def test_layout_persistent_rail(site, tmp_path) -> None:
    skip_without_browser()
    report = measure(DEFAULT_PATHS, MEASURE_JS, viewport=VIEWPORT,
                     scroll=SCROLL, tmp_path=tmp_path,
                     login=sign_in_path(admin_token()))
    failures = []
    for path in DEFAULT_PATHS:
        before, after = report[path]["before"], report[path]["afterScroll"]
        narrowed = (not before.get("scrolls")) or (
            after.get("barScrolled") and after.get("barWidth", 9999) <= 722)
        # 滚动前后底栏位置不动，才算「常驻」。
        stays = (abs(before.get("barBottom", -1) - after.get("barBottom", -2)) <= 1
                 and abs(before.get("barTop", -1) - after.get("barTop", -2)) <= 1)
        ok = (before.get("barPosition") == "fixed"
              and before.get("barPinnedBottom") and before.get("barFullWidth")
              and before.get("barTall") and before.get("barNoHairline")
              and before.get("mainLeft") == 0
              and before.get("mainHeightMatchesViewportMinus44")
              and before.get("mainBottomFlushToBar")
              and before.get("startBtn") is True
              and before.get("mainBottomRadius") == 26
              and before.get("mainTopLeftRadius") == 0
              and before.get("band") is True
              and before.get("barGlass") is True
              and before.get("barFloatsOnTop") and before.get("barWideAtRest")
              and before.get("mainTopPadding") == "80px"
              and narrowed and stays)
        print(("PASS " if ok else "FAIL ") + path +
              f"  bar={before.get('barRight')}x{before.get('barHeight')}"
              f"  pinned={before.get('barPinnedBottom')}"
              f"  full_width={before.get('barFullWidth')}"
              f"  hairline_ok={before.get('barNoHairline')}"
              f"  main_left={before.get('mainLeft')}"
              f"  main_h={before.get('mainHeight')}"
              f"  gap_to_bar={before.get('mainBottomGapToBar')}"
              f"  capsule={before.get('barWidth')}x{before.get('barHeight')}"
              f"  floats={before.get('barFloatsOnTop')}"
              f"  stable={stays}")
        if not ok:
            failures.append(path)
    assert not failures, f"the nav bar is not a persistent bar on: {failures}"
