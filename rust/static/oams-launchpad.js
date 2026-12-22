// 「我的」启动台交互：搜索、类型筛选、整理（拖动/前移后移/移除/加回常用）与按账号保存。
(function () {
  'use strict';
  var stateEl = document.getElementById('lp-state');
  var favGrid = document.getElementById('lp-favorites');
  if (!stateEl || !favGrid) return;
  var state;
  try {
    state = JSON.parse(stateEl.textContent || '{}');
  } catch (e) {
    return;
  }
  var items = Array.isArray(state.items) ? state.items : [];
  var byKey = {};
  items.forEach(function (item) {
    if (item && typeof item.key === 'string') byKey[item.key] = item;
  });
  var seen = {};
  var favorites = (Array.isArray(state.favorite_keys) ? state.favorite_keys : []).filter(function (key) {
    if (!byKey[key] || seen[key]) return false;
    seen[key] = true;
    return true;
  });
  var lastSaved = favorites.slice();
  var csrf = state.csrf || '';
  var gripSvg = state.grip_svg || '';
  var editing = false;
  var query = '';
  var filter = 'all';
  var saving = false;
  var saveQueued = false;
  var saveMessage = '';
  var lastFailedKeys = null;
  var lastFailedMessage = '';
  var dragKey = null;

  var editBtn = document.getElementById('lp-edit');
  var resetBtn = document.getElementById('lp-reset');
  var tip = document.getElementById('lp-tip');
  var favCount = document.getElementById('lp-fav-count');
  var favEmpty = document.getElementById('lp-fav-empty');
  var catalogEmpty = document.getElementById('lp-catalog-empty');
  var catalogCount = document.getElementById('lp-catalog-count');
  var searchInput = document.getElementById('lp-search');
  var statusRow = document.getElementById('lp-status-row');
  var statusEl = document.getElementById('lp-status');
  var retryBtn = document.getElementById('lp-retry');
  var filterBtns = Array.prototype.slice.call(document.querySelectorAll('.lp-filter'));
  var catalogGrids = Array.prototype.slice.call(document.querySelectorAll('.lp-catalog-grid'));
  var catalogGroups = Array.prototype.slice.call(document.querySelectorAll('.lp-group'));
  var groupToggles = Array.prototype.slice.call(document.querySelectorAll('.lp-group-toggle'));
  var expandedGroups = {};
  groupToggles.forEach(function (button) {
    expandedGroups[button.dataset.group || ''] = button.getAttribute('aria-expanded') === 'true';
  });

  function el(tag, className, text) {
    var node = document.createElement(tag);
    if (className) node.className = className;
    if (text !== undefined && text !== null) node.textContent = text;
    return node;
  }

  function clearChildren(node) {
    while (node.firstChild) node.removeChild(node.firstChild);
  }

  function iconNode(markup) {
    var plate = el('span', 'lp-icon');
    plate.setAttribute('aria-hidden', 'true');
    var svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
    svg.setAttribute('viewBox', '0 0 24 24');
    svg.setAttribute('fill', 'none');
    svg.setAttribute('stroke', 'currentColor');
    svg.setAttribute('stroke-width', '2');
    svg.setAttribute('stroke-linecap', 'round');
    svg.setAttribute('stroke-linejoin', 'round');
    svg.setAttribute('aria-hidden', 'true');
    // 图标路径由服务端按白名单从静态 Lucide 集生成，不含用户输入。
    svg.innerHTML = markup || '';
    plate.appendChild(svg);
    return plate;
  }

  function makeControl(act, key, label, title, extraClass) {
    var button = el('button', 'lp-control' + (extraClass ? ' ' + extraClass : ''), label);
    button.type = 'button';
    button.dataset.act = act;
    button.dataset.key = key;
    button.setAttribute('aria-label', title);
    return button;
  }

  function buildFavoriteCard(item, index, total) {
    var card = el('div', 'lp-card');
    card.dataset.key = item.key;
    card.dataset.kind = item.kind;
    card.dataset.search = item.search || '';
    var link = el('a', 'lp-card-main');
    link.href = item.href;
    link.setAttribute('aria-label', '打开：' + item.title);
    link.appendChild(iconNode(item.icon_svg));
    var text = el('span', 'lp-card-text');
    text.appendChild(el('span', 'lp-card-title', item.title));
    if (item.meta) text.appendChild(el('span', 'lp-card-meta', item.meta));
    link.appendChild(text);
    card.appendChild(link);

    var handle = el('span', 'lp-drag-handle');
    handle.title = '拖动排序';
    handle.setAttribute('aria-hidden', 'true');
    var svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
    svg.setAttribute('viewBox', '0 0 24 24');
    svg.setAttribute('fill', 'none');
    svg.setAttribute('stroke', 'currentColor');
    svg.setAttribute('stroke-width', '2');
    svg.setAttribute('stroke-linecap', 'round');
    svg.setAttribute('stroke-linejoin', 'round');
    svg.setAttribute('aria-hidden', 'true');
    svg.innerHTML = gripSvg;
    handle.appendChild(svg);
    handle.hidden = !editing;
    card.appendChild(handle);

    var controls = el('div', 'lp-card-controls');
    controls.hidden = !editing;
    var up = makeControl('up', item.key, '前移', '前移：' + item.title, '');
    var down = makeControl('down', item.key, '后移', '后移：' + item.title, '');
    var remove = makeControl('remove', item.key, '移除', '从常用移除：' + item.title, 'lp-control-remove');
    up.disabled = index === 0;
    down.disabled = index + 1 >= total;
    controls.appendChild(up);
    controls.appendChild(down);
    controls.appendChild(remove);
    card.appendChild(controls);

    card.draggable = editing;
    if (editing) {
      link.tabIndex = -1;
      link.setAttribute('aria-hidden', 'true');
    }
    return card;
  }

  function renderFavorites(focus) {
    clearChildren(favGrid);
    favorites.forEach(function (key, index) {
      var item = byKey[key];
      if (!item) return;
      favGrid.appendChild(buildFavoriteCard(item, index, favorites.length));
    });
    favGrid.classList.toggle('is-editing', editing);
    if (favCount) favCount.textContent = String(favorites.length);
    applyFilters();
    if (focus && focus.key) {
      var target = null;
      Array.prototype.forEach.call(favGrid.children, function (card) {
        if (card.dataset && card.dataset.key === focus.key) target = card;
      });
      if (target) {
        var button = target.querySelector('[data-act="' + focus.act + '"]');
        if (!button || button.disabled) button = target.querySelector('.lp-control:not(:disabled)');
        if (button) button.focus();
      }
    }
  }

  function updateCatalog() {
    Array.prototype.forEach.call(document.querySelectorAll('.lp-catalog-grid .lp-toggle'), function (button) {
      var key = button.dataset.key;
      var item = byKey[key];
      if (!item) return;
      var inFav = favorites.indexOf(key) !== -1;
      button.textContent = inFav ? '移出常用' : '加到常用';
      button.dataset.favorite = inFav ? 'true' : 'false';
      button.setAttribute('aria-label', (inFav ? '移出常用：' : '加到常用：') + item.title);
    });
  }

  function setStatus(text, kind, retry) {
    if (statusEl) {
      statusEl.textContent = text || '';
      statusEl.dataset.state = kind || '';
    }
    if (statusRow) statusRow.hidden = !text;
    if (retryBtn) retryBtn.hidden = !retry;
  }

  function setEditing(next) {
    editing = !!next;
    if (editBtn) {
      editBtn.textContent = editing ? '完成' : '整理';
      editBtn.setAttribute('aria-pressed', editing ? 'true' : 'false');
    }
    if (resetBtn) resetBtn.hidden = !editing;
    if (tip) tip.hidden = !editing;
    catalogGrids.forEach(function (grid) {
      grid.classList.toggle('is-editing', editing);
      Array.prototype.forEach.call(grid.querySelectorAll('.lp-card'), function (card) {
        var controls = card.querySelector('.lp-card-controls');
        if (controls) controls.hidden = !editing;
        var link = card.querySelector('.lp-card-main');
        if (link) {
          if (editing) {
            link.tabIndex = -1;
            link.setAttribute('aria-hidden', 'true');
          } else {
            link.removeAttribute('tabindex');
            link.removeAttribute('aria-hidden');
          }
        }
      });
    });
    renderFavorites();
    if (!editing && (!statusEl || statusEl.dataset.state !== 'error')) {
      if (favorites.length) setStatus('已保存', 'ok', false);
      else setStatus('', '', false);
    } else if (editing && (!statusEl || statusEl.dataset.state !== 'error')) {
      setStatus('整理中：拖动或前移、后移调整，改完点「完成」。', 'info', false);
    }
  }

  function arraysEqual(a, b) {
    if (a.length !== b.length) return false;
    for (var i = 0; i < a.length; i++) {
      if (a[i] !== b[i]) return false;
    }
    return true;
  }

  function sendSave() {
    saving = true;
    saveQueued = false;
    setStatus('正在保存…', 'pending', false);
    var snapshot = favorites.slice();
    fetch('/me/layout', {
      method: 'POST',
      credentials: 'same-origin',
      headers: { 'Content-Type': 'application/json', 'X-CSRF-Token': csrf },
      body: JSON.stringify({ keys: snapshot })
    }).then(function (response) {
      return response.json().catch(function () { return {}; }).then(function (data) {
        if (response.status === 409) {
          setStatus((data && data.error) || '入口清单有变化，正在刷新…', 'error', false);
          window.setTimeout(function () { window.location.reload(); }, 600);
          return { aborted: true };
        }
        if (!response.ok) {
          throw new Error((data && data.error) || '保存失败');
        }
        return data;
      });
    }).then(function (result) {
      if (!result || result.aborted) {
        saving = false;
        return;
      }
      lastSaved = snapshot.slice();
      lastFailedKeys = null;
      saving = false;
      if (saveQueued || !arraysEqual(favorites, snapshot)) {
        sendSave();
        return;
      }
      setStatus(saveMessage || '已保存', 'ok', false);
    }).catch(function (error) {
      saving = false;
      saveQueued = false;
      var failedKeys = favorites.slice();
      var failedMessage = saveMessage;
      favorites = lastSaved.slice();
      lastFailedKeys = failedKeys;
      lastFailedMessage = failedMessage;
      renderFavorites();
      updateCatalog();
      applyFilters();
      setStatus('没保存上，已退回调整前。' + (error && error.message ? '（' + error.message + '）' : ''), 'error', true);
    });
  }

  function queueSave(message) {
    if (message) saveMessage = message;
    if (saving) {
      saveQueued = true;
      return;
    }
    sendSave();
  }

  function commitFavorites(next, message, focus) {
    favorites = next.slice();
    saveMessage = message || '已保存';
    renderFavorites(focus);
    updateCatalog();
    applyFilters();
    queueSave(saveMessage);
  }

  function applyFilters() {
    var q = query.trim().toLowerCase();
    var visibleFav = 0;
    Array.prototype.forEach.call(favGrid.querySelectorAll('.lp-card'), function (card) {
      var match = !q || (card.dataset.search || '').indexOf(q) !== -1;
      card.hidden = !match;
      if (match) visibleFav += 1;
    });
    if (favEmpty) {
      if (!favorites.length) {
        favEmpty.hidden = false;
        favEmpty.textContent = '常用里还没有入口。点「整理」，从下面的全部入口里添加。';
      } else if (!visibleFav) {
        favEmpty.hidden = false;
        favEmpty.textContent = '常用里没有匹配的入口。';
      } else {
        favEmpty.hidden = true;
      }
    }
    var totalVisible = 0;
    var filtering = !!q || filter !== 'all';
    Array.prototype.forEach.call(catalogGroups, function (group) {
      var kind = group.dataset.group || '';
      var groupVisible = 0;
      Array.prototype.forEach.call(group.querySelectorAll('.lp-card'), function (card) {
        var matchKind = filter === 'all' || kind === filter;
        var matchQuery = !q || (card.dataset.search || '').indexOf(q) !== -1;
        var show = matchKind && matchQuery;
        card.hidden = !show;
        if (show) groupVisible += 1;
      });
      group.hidden = groupVisible === 0;
      totalVisible += groupVisible;
      var grid = group.querySelector('.lp-catalog-grid');
      var toggle = group.querySelector('.lp-group-toggle');
      var open = editing || filtering || !!expandedGroups[kind];
      if (grid) grid.hidden = !open;
      if (toggle) {
        toggle.setAttribute('aria-expanded', open ? 'true' : 'false');
        toggle.disabled = open && (editing || filtering);
      }
    });
    if (catalogEmpty) {
      var hasCatalog = items.length > 0;
      catalogEmpty.hidden = totalVisible > 0;
      if (!catalogEmpty.hidden) {
        catalogEmpty.textContent = hasCatalog
          ? '没有找到匹配的入口，换个关键词或筛选试试。'
          : '当前账号还没有可用的页面或功能，请联系管理员开通。';
      }
    }
    if (catalogCount) catalogCount.textContent = String(items.length);
  }

  function toggleFavorite(key) {
    var item = byKey[key];
    if (!item) return;
    var index = favorites.indexOf(key);
    if (index !== -1) {
      var next = favorites.slice();
      next.splice(index, 1);
      commitFavorites(next, '已从常用移除：' + item.title);
      return;
    }
    if (favorites.length >= 64) {
      setStatus('常用入口最多放 64 个。', 'error', false);
      return;
    }
    var next = favorites.slice();
    next.push(key);
    commitFavorites(next, '已加到常用：' + item.title);
  }

  function moveFavorite(key, delta) {
    var item = byKey[key];
    var index = favorites.indexOf(key);
    if (!item || index === -1) return;
    var target = index + delta;
    if (target < 0 || target >= favorites.length) return;
    var next = favorites.slice();
    next.splice(index, 1);
    next.splice(target, 0, key);
    commitFavorites(next, '已保存：' + item.title + ' 移到第 ' + (target + 1) + ' 位', { key: key, act: delta < 0 ? 'up' : 'down' });
  }

  function removeFavorite(key) {
    var item = byKey[key];
    var index = favorites.indexOf(key);
    if (!item || index === -1) return;
    var next = favorites.slice();
    next.splice(index, 1);
    var focus = null;
    if (next.length) {
      focus = { key: next[Math.min(index, next.length - 1)], act: 'remove' };
    }
    commitFavorites(next, '已从常用移除：' + item.title, focus);
    if (!next.length && editBtn) editBtn.focus();
  }

  function clearDropMarks() {
    Array.prototype.forEach.call(favGrid.querySelectorAll('.drop-before, .drop-after'), function (card) {
      card.classList.remove('drop-before', 'drop-after');
    });
  }

  function dropPosition(event, card) {
    var rect = card.getBoundingClientRect();
    return event.clientX > rect.left + rect.width / 2 ? 'after' : 'before';
  }

  document.addEventListener('click', function (event) {
    var target = event.target;
    if (!target || !target.closest) return;
    if (editBtn && target.closest('#lp-edit')) {
      setEditing(!editing);
      return;
    }
    if (resetBtn && target.closest('#lp-reset')) {
      if (saving) return;
      saving = true;
      setStatus('正在恢复默认…', 'pending', false);
      fetch('/me/layout', {
        method: 'POST',
        credentials: 'same-origin',
        headers: { 'Content-Type': 'application/json', 'X-CSRF-Token': csrf },
        body: JSON.stringify({ reset: true })
      }).then(function (response) {
        return response.json().catch(function () { return {}; }).then(function (data) {
          if (!response.ok) throw new Error((data && data.error) || '恢复失败');
          return data;
        });
      }).then(function (data) {
        saving = false;
        saveQueued = false;
        lastFailedKeys = null;
        Object.keys(expandedGroups).forEach(function (kind) { expandedGroups[kind] = false; });
        favorites = (Array.isArray(data.keys) ? data.keys : []).filter(function (key) { return !!byKey[key]; });
        lastSaved = favorites.slice();
        saveMessage = '已恢复默认布局';
        renderFavorites();
        updateCatalog();
        applyFilters();
        setStatus('已恢复默认布局', 'ok', false);
      }).catch(function (error) {
        saving = false;
        setStatus('没恢复上，布局未变。' + (error && error.message ? '（' + error.message + '）' : ''), 'error', false);
      });
      return;
    }
    if (retryBtn && target.closest('#lp-retry')) {
      if (!lastFailedKeys || saving) return;
      var retry = lastFailedKeys.slice();
      var message = lastFailedMessage;
      lastFailedKeys = null;
      favorites = retry;
      saveMessage = message || '已保存';
      renderFavorites();
      updateCatalog();
      applyFilters();
      queueSave(saveMessage);
      return;
    }
    var groupToggle = target.closest('.lp-group-toggle');
    if (groupToggle) {
      if (groupToggle.disabled) return;
      var groupKind = groupToggle.dataset.group || '';
      expandedGroups[groupKind] = !expandedGroups[groupKind];
      applyFilters();
      return;
    }
    var filterBtn = target.closest('.lp-filter');
    if (filterBtn) {
      filter = filterBtn.dataset.filter || 'all';
      filterBtns.forEach(function (button) {
        var active = button === filterBtn;
        button.classList.toggle('is-active', active);
        button.setAttribute('aria-pressed', active ? 'true' : 'false');
      });
      applyFilters();
      return;
    }
    var button = target.closest('button[data-act]');
    if (!button) return;
    var act = button.dataset.act;
    var key = button.dataset.key;
    if (act === 'toggle') toggleFavorite(key);
    else if (act === 'up') moveFavorite(key, -1);
    else if (act === 'down') moveFavorite(key, 1);
    else if (act === 'remove') removeFavorite(key);
  });

  if (searchInput) {
    searchInput.addEventListener('input', function () {
      query = searchInput.value || '';
      applyFilters();
    });
  }

  // 拖动排序只在编辑态生效；键盘和触屏用每张卡的前移、后移、移除按钮。
  favGrid.addEventListener('dragstart', function (event) {
    if (!editing) return;
    var target = event.target;
    var card = target && target.closest ? target.closest('.lp-card') : null;
    if (!card || !favGrid.contains(card)) return;
    dragKey = card.dataset.key;
    card.classList.add('is-dragging');
    if (event.dataTransfer) {
      event.dataTransfer.effectAllowed = 'move';
      try { event.dataTransfer.setData('text/plain', dragKey); } catch (e) {}
    }
  });
  favGrid.addEventListener('dragend', function () {
    dragKey = null;
    Array.prototype.forEach.call(favGrid.querySelectorAll('.is-dragging'), function (card) {
      card.classList.remove('is-dragging');
    });
    clearDropMarks();
  });
  favGrid.addEventListener('dragover', function (event) {
    if (!editing || !dragKey) return;
    var target = event.target;
    var card = target && target.closest ? target.closest('.lp-card') : null;
    if (!card || !favGrid.contains(card) || card.dataset.key === dragKey) return;
    event.preventDefault();
    if (event.dataTransfer) event.dataTransfer.dropEffect = 'move';
    clearDropMarks();
    card.classList.add(dropPosition(event, card) === 'after' ? 'drop-after' : 'drop-before');
  });
  favGrid.addEventListener('drop', function (event) {
    if (!editing || !dragKey) return;
    var target = event.target;
    var card = target && target.closest ? target.closest('.lp-card') : null;
    if (!card || !favGrid.contains(card) || card.dataset.key === dragKey) return;
    event.preventDefault();
    var dragged = dragKey;
    dragKey = null;
    clearDropMarks();
    var next = favorites.slice();
    var from = next.indexOf(dragged);
    var to = next.indexOf(card.dataset.key);
    if (from === -1 || to === -1) return;
    var position = dropPosition(event, card);
    next.splice(from, 1);
    to = next.indexOf(card.dataset.key);
    next.splice(position === 'after' ? to + 1 : to, 0, dragged);
    if (!arraysEqual(next, favorites)) {
      commitFavorites(next, '已保存：顺序已更新');
    }
    Array.prototype.forEach.call(favGrid.querySelectorAll('.is-dragging'), function (node) {
      node.classList.remove('is-dragging');
    });
  });

  // 初始状态由服务端渲染；这里只对齐脚本状态并启用交互。
  renderFavorites();
  updateCatalog();
  applyFilters();
})();
