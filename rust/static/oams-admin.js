/* 成员、权限、组织图标与花名册的浏览器交互。
   抽屉和弹窗用原生 <dialog>：Esc、顶层遮罩与关闭后的焦点回收由浏览器兜底，
   这里只补「点遮罩关闭」「关闭后回到触发按钮」「去掉自动打开参数」。 */
(function () {
  'use strict';

  function all(selector, root) {
    return Array.prototype.slice.call((root || document).querySelectorAll(selector));
  }

  // ---- 花名册：默认按部门卡片，筛选即时生效并写回地址栏 --------------------
  (function roster() {
    var app = document.getElementById('roster-app');
    if (!app) return;
    var q = document.getElementById('roster-q');
    var dept = document.getElementById('roster-dept');
    var status = document.getElementById('roster-status');
    var clear = document.getElementById('roster-clear');
    var shownEl = document.getElementById('roster-shown');
    var empty = document.getElementById('roster-empty');
    var form = document.getElementById('roster-filters');
    var rows = all('[data-roster-row]', app);
    var groups = all('[data-roster-group]', app);
    var chips = all('[data-roster-status-chip]', app);
    var viewButtons = all('button[data-roster-view]');
    if (!q || !dept || !status) return;

    var params = new URLSearchParams(location.search);
    q.value = params.get('q') || '';
    dept.value = params.get('dept') || '';
    status.value = params.get('status') || '';
    if (['active', 'pending', 'suspended', 'departed'].indexOf(status.value) < 0) status.value = '';

    function currentView() {
      return params.get('view') === 'list' ? 'list' : 'cards';
    }

    function writeUrl() {
      var next = new URLSearchParams(location.search);
      if (q.value.trim()) next.set('q', q.value.trim()); else next.delete('q');
      if (dept.value) next.set('dept', dept.value); else next.delete('dept');
      if (status.value) next.set('status', status.value); else next.delete('status');
      if (app.getAttribute('data-roster-view') === 'list') next.set('view', 'list'); else next.delete('view');
      var query = next.toString();
      history.replaceState(null, '', location.pathname + (query ? '?' + query : '') + location.hash);
    }

    function apply() {
      var word = q.value.trim().toLowerCase();
      var deptValue = dept.value;
      var statusValue = status.value;
      var active = !!(word || deptValue || statusValue);
      var shown = 0;
      rows.forEach(function (row) {
        var hit = (!word || (row.getAttribute('data-search') || '').toLowerCase().indexOf(word) >= 0) &&
          (!deptValue || row.getAttribute('data-org') === deptValue) &&
          (!statusValue || row.getAttribute('data-status') === statusValue);
        row.hidden = !hit;
        if (hit && row.closest('[data-roster-panel="cards"]')) shown += 1;
      });
      groups.forEach(function (group) {
        var count = 0;
        all('[data-roster-row]', group).forEach(function (row) { if (!row.hidden) count += 1; });
        group.hidden = count === 0;
        var badge = group.querySelector('[data-group-count]');
        if (badge) badge.textContent = String(count);
      });
      chips.forEach(function (chip) {
        var on = chip.getAttribute('data-roster-status-chip') === statusValue;
        chip.setAttribute('aria-pressed', on ? 'true' : 'false');
        chip.classList.toggle('is-on', on);
      });
      if (shownEl) {
        shownEl.hidden = !active;
        shownEl.textContent = active ? '找到 ' + shown + ' 人' : '';
      }
      if (clear) clear.hidden = !active;
      if (empty) empty.hidden = shown !== 0;
      writeUrl();
    }

    function setView(view) {
      app.setAttribute('data-roster-view', view);
      all('[data-roster-panel]', app).forEach(function (panel) {
        panel.hidden = panel.getAttribute('data-roster-panel') !== view;
      });
      viewButtons.forEach(function (button) {
        var on = button.getAttribute('data-roster-view') === view;
        button.classList.toggle('is-on', on);
        button.setAttribute('aria-pressed', on ? 'true' : 'false');
      });
      writeUrl();
    }

    function clearAll() {
      q.value = '';
      dept.value = '';
      status.value = '';
      apply();
      q.focus();
    }

    q.addEventListener('input', apply);
    dept.addEventListener('change', apply);
    status.addEventListener('change', apply);
    if (form) form.addEventListener('submit', function (event) { event.preventDefault(); apply(); });
    if (clear) clear.addEventListener('click', clearAll);
    all('[data-roster-clear-all]', app).forEach(function (button) { button.addEventListener('click', clearAll); });
    chips.forEach(function (chip) {
      chip.addEventListener('click', function () {
        var key = chip.getAttribute('data-roster-status-chip') || '';
        status.value = status.value === key ? '' : key;
        apply();
      });
    });
    viewButtons.forEach(function (button) {
      button.addEventListener('click', function () {
        setView(button.getAttribute('data-roster-view') === 'list' ? 'list' : 'cards');
      });
    });
    setView(currentView());
    apply();
  })();

  // ---- 组织图标弹窗：按中文名或英文 key 即时筛选；选中仍提交表单里的 radio ----
  (function iconPicker() {
    var dialog = document.getElementById('icon-dialog');
    if (!dialog) return;
    var input = dialog.querySelector('[data-icon-search]');
    var choices = all('[data-icon-choice]', dialog);
    var groups = all('[data-icon-group]', dialog);
    var empty = dialog.querySelector('[data-icon-empty]');
    var count = dialog.querySelector('[data-icon-count]');
    var clearButtons = all('[data-icon-search-clear]', dialog);
    if (!input || !choices.length) return;

    function normalize(value) {
      return (value || '').trim().toLowerCase();
    }

    function apply() {
      var query = normalize(input.value);
      var shown = 0;
      groups.forEach(function (group) {
        var groupShown = 0;
        all('[data-icon-choice]', group).forEach(function (choice) {
          var haystack = normalize(
            (choice.getAttribute('data-icon-label') || '') + ' ' + (choice.getAttribute('data-icon-key') || '')
          );
          var hit = !query || haystack.indexOf(query) >= 0;
          choice.hidden = !hit;
          if (hit) groupShown += 1;
        });
        group.hidden = groupShown === 0;
        shown += groupShown;
        var badge = group.querySelector('[data-group-count]');
        if (badge) {
          var total = badge.getAttribute('data-group-total') || '';
          badge.textContent = query && groupShown !== Number(total) ? groupShown + '/' + total : total;
        }
      });
      if (count) count.textContent = query ? '找到 ' + shown + ' 个' : '共 ' + choices.length + ' 个';
      if (empty) empty.hidden = shown !== 0;
      clearButtons.forEach(function (button) { button.hidden = !query; });
    }

    function clearSearch() {
      input.value = '';
      apply();
      input.focus();
    }

    input.addEventListener('input', apply);
    input.addEventListener('keydown', function (event) {
      // 搜索框在保存表单里：回车只用于筛选，不能误提交保存。
      if (event.key === 'Enter') event.preventDefault();
    });
    clearButtons.forEach(function (button) { button.addEventListener('click', clearSearch); });
    apply();
  })();

  // ---- 抽屉和弹窗：自动打开、关闭按钮、遮罩、关闭后焦点 ---------------------
  var dialogs = all('dialog');
  function showDialog(dialog, opener) {
    if (!dialog || dialog.open || typeof dialog.showModal !== 'function') return;
    // 自动打开时没有触发按钮（null），关闭后按 dialog 类型找回对应列表行或按钮；不要退回 body。
    dialog._returnFocus = opener || null;
    dialog.showModal();
    if (dialog.id === 'icon-dialog') {
      // 当前图标可能在新分组里；打开时只滚动弹窗内部，把它带回视野。
      var selected = dialog.querySelector('.icon-choice.is-current');
      if (selected && typeof selected.scrollIntoView === 'function') selected.scrollIntoView({ block: 'nearest' });
    }
    var close = dialog.querySelector('[data-dialog-close]');
    if (close) close.focus();
  }

  dialogs.forEach(function (dialog) {
    dialog.addEventListener('click', function (event) {
      if (event.target === dialog) dialog.close();
    });
    dialog.addEventListener('close', function () {
      var url = new URL(location.href);
      var changed = false;
      var id = dialog.id;
      if (id === 'member-drawer' && url.searchParams.has('member')) {
        url.searchParams.delete('member');
        changed = true;
      } else if (id === 'invite-drawer' && url.searchParams.has('invite')) {
        url.searchParams.delete('invite');
        changed = true;
      } else if (id === 'new-member-drawer' && url.searchParams.has('new')) {
        url.searchParams.delete('new');
        changed = true;
      } else if (id === 'icon-dialog' && url.searchParams.has('icon')) {
        url.searchParams.delete('icon');
        changed = true;
      } else if (id === 'org-create-drawer' && url.searchParams.has('new')) {
        url.searchParams.delete('new');
        changed = true;
      }
      if (changed) {
        history.replaceState(null, '', url.pathname + (url.search || '') + url.hash);
      }
      var target = dialog._returnFocus;
      if (!target && id === 'member-drawer') {
        target = document.querySelector('[data-member-link="' + (dialog.getAttribute('data-member-id') || '') + '"]');
      }
      if (!target && id === 'invite-drawer') target = document.querySelector('[data-open-dialog="invite-drawer"]');
      if (!target && id === 'new-member-drawer') target = document.querySelector('[data-open-dialog="new-member-drawer"]');
      if (!target && id === 'org-create-drawer') target = document.querySelector('[data-open-dialog="org-create-drawer"]');
      if (!target && id === 'icon-dialog') {
        var org = dialog.getAttribute('data-org') || '';
        target = org ? document.querySelector('[data-org-icon-link][href="/setup?icon=' + org + '"]') : null;
      }
      if (target && typeof target.focus === 'function') {
        // 浏览器在 close 事件之后还会做一次自己的焦点回收；放到下一轮任务，确保最终落回触发按钮。
        setTimeout(function () {
          if (document.contains(target)) {
            try { target.focus(); } catch (error) {}
          }
        }, 0);
      }
    });
    if (dialog.getAttribute('data-auto-open') === 'true') {
      dialog._returnFocus = null;
      showDialog(dialog, null);
    }
  });

  all('[data-open-dialog]').forEach(function (trigger) {
    trigger.addEventListener('click', function (event) {
      var id = trigger.getAttribute('data-open-dialog');
      var dialog = id ? document.getElementById(id) : null;
      if (!dialog) return;
      event.preventDefault();
      showDialog(dialog, trigger);
    });
  });

  document.addEventListener('click', function (event) {
    var closer = event.target.closest ? event.target.closest('[data-dialog-close]') : null;
    if (closer) {
      var dialog = closer.closest('dialog');
      if (dialog) dialog.close();
      return;
    }
    var detailsCloser = event.target.closest ? event.target.closest('[data-details-close]') : null;
    if (detailsCloser) {
      var details = detailsCloser.closest('details');
      if (details) {
        var summary = details.querySelector('summary');
        details.open = false;
        if (summary) summary.focus();
      }
    }
  });

  // ---- 一次性密码 / 令牌 / 邀请：复制 --------------------------------------
  function copyText(text, target, button) {
    var status = document.querySelector('[data-copy-status="' + target + '"]');
    function done(ok) {
      if (status) status.textContent = ok ? '已复制' : '复制失败，请手动选择';
      if (button) button.setAttribute('aria-live', 'polite');
    }
    function fallback() {
      var temp = null;
      var textarea = document.getElementById(target);
      if (textarea && textarea.tagName === 'TEXTAREA') {
        textarea.focus();
        textarea.select();
        try { done(document.execCommand('copy')); } catch (error) { done(false); }
        return;
      }
      temp = document.createElement('textarea');
      temp.value = text;
      temp.setAttribute('readonly', '');
      temp.style.position = 'fixed';
      temp.style.left = '-9999px';
      document.body.appendChild(temp);
      temp.select();
      var ok = false;
      try { ok = document.execCommand('copy'); } catch (error) { ok = false; }
      document.body.removeChild(temp);
      done(ok);
    }
    if (navigator.clipboard && window.isSecureContext) {
      navigator.clipboard.writeText(text).then(function () { done(true); }, fallback);
    } else {
      fallback();
    }
  }
  all('[data-copy-target]').forEach(function (button) {
    button.addEventListener('click', function () {
      var target = button.getAttribute('data-copy-target');
      var el = target ? document.getElementById(target) : null;
      if (!el) return;
      var text = el.tagName === 'TEXTAREA' || el.tagName === 'INPUT' ? el.value : (el.textContent || '');
      copyText(text, target, button);
    });
  });

  // ---- 成员筛选：下拉即筛，搜索轻量防抖，地址栏保留条件 ---------------------
  all('[data-auto-filter]').forEach(function (form) {
    var search = form.querySelector('input[type="search"]');
    var timer = null;
    var go = function () {
      var params = new URLSearchParams();
      all('input, select', form).forEach(function (field) {
        if (!field.name) return;
        var value = (field.value || '').trim();
        if (value) params.set(field.name, value);
      });
      var query = params.toString();
      location.assign((form.getAttribute('action') || location.pathname) + (query ? '?' + query : ''));
    };
    all('select', form).forEach(function (select) {
      select.addEventListener('change', go);
    });
    if (search) {
      search.addEventListener('input', function () {
        if (timer) clearTimeout(timer);
        timer = setTimeout(go, 450);
      });
    }
    form.addEventListener('submit', function (event) {
      event.preventDefault();
      go();
    });
  });

  // ---- 添加权限：常用组合勾选、自定义天数、岗位按部门过滤 -------------------
  all('[data-grant-form]').forEach(function (form) {
    var preset = form.querySelector('[data-preset-select]');
    var days = form.querySelector('[data-days-preset]');
    var customDays = form.querySelector('[data-days-custom]');
    if (preset) {
      preset.addEventListener('change', function () {
        if (!preset.value) return;
        var option = preset.options[preset.selectedIndex];
        var list = (option.getAttribute('data-items') || '').split(',').filter(Boolean);
        all('input[name="items"]', form).forEach(function (box) {
          box.checked = list.indexOf(box.value) >= 0;
        });
      });
    }
    if (days && customDays) {
      var syncDays = function () {
        var custom = days.value === 'custom';
        customDays.disabled = !custom;
        if (custom) customDays.focus();
      };
      days.addEventListener('change', syncDays);
      syncDays();
    }
  });

  all('[data-position-filter]').forEach(function (form) {
    var org = form.querySelector('[data-role="org-filter"]');
    var position = form.querySelector('[data-role="position-select"]');
    if (!org || !position) return;
    var sync = function () {
      var orgValue = org.value;
      all('option', position).forEach(function (option) {
        if (!option.value) return;
        option.disabled = !!orgValue && option.getAttribute('data-org') !== orgValue;
      });
      var selected = position.options[position.selectedIndex];
      if (selected && selected.disabled) position.value = '';
    };
    org.addEventListener('change', sync);
    sync();
  });
})();
