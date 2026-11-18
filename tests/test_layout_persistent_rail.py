"""Measure the running site in a real browser: is the nav a persistent bar?

导航从左侧常驻栏改成了贴底的开始栏：本条验的是「导航永远在那儿」这件事还在——
底栏贴底、拉满全宽、页面滚动时不移动，内容不再被左侧栏占掉一列。旧的左栏断言
换成底栏断言，语义（导航常驻、内容让位）保持不变。

设计口径 80cb58a（2026-11-18）：≥761 时页面与底栏交接处改圆角，内容区高度收到
100vh − 44px、四角 --r-card(26)、padding-bottom 28px，底栏撤掉 border-top
（原 45 高含 1px 发丝线，现 44 高）；≤760 仍保留 1px 上边线（总高 45）。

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
  return {
    barLeft: Math.round(r.left), barRight: Math.round(r.right),
    barTop: Math.round(r.top), barBottom: Math.round(r.bottom),
    barHeight: Math.round(r.height), viewportHeight: window.innerHeight,
    barPosition: getComputedStyle(bar).position,
    // 底栏贴底拉满：左右到视口两边，下沿压着视口下沿。
    barPinnedBottom: Math.abs(r.bottom - window.innerHeight) <= 1,
    barFullWidth: Math.abs(r.width - window.innerWidth) <= 1,
    // 80cb58a：≥761 撤掉 border-top（原 45 高含 1px 发丝线，现 44 高）；
    // ≤760 仍保留 1px 上边线，总高 45。按视口宽判定两档口径。
    barTall: Math.abs(Math.round(r.height) - (wide ? 44 : 45)) <= 1,
    // 宽 ≥761 时无发丝线（0），宽 ≤760 时仍为 1px。
    barNoHairline: getComputedStyle(bar).borderTopWidth === (wide ? '0px' : '1px'),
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
    // 80cb58a（≥761）：主区高度收到 100vh − 44、padding-bottom 为 28px，
    // 页底与底栏上沿齐平（gap 0），不再靠 44px 内边距让位。
    mainHeight: Math.round(m.height),
    mainBottomGapToBar: Math.round(r.top - m.bottom),
    mainHeightMatchesViewportMinus44: Math.abs(Math.round(m.height) - (window.innerHeight - 44)) <= 1,
    mainBottomFlushToBar: Math.abs(r.top - m.bottom) <= 1,
    // 开始按钮是底栏的第一件东西，44 见方。
    startBtn: (() => {
      const el = document.querySelector('#start-btn');
      if (!el) return null;
      const s = el.getBoundingClientRect();
      return Math.round(s.width) === 44 && Math.round(s.height) === 44;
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
              and before.get("barFloatsOnTop") and before.get("barWideAtRest")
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
