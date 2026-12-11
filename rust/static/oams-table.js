/* 明细表一次交多条：复制最后一行、清空、按行号改 name/id/for。
   这一行填的东西会单独存成一条记录（服务端按 name 里的 @行号 分组）。
   已存的记录不在这里撤——那要去页面下面的「最近记录」，那里记审计。 */
(function () {
  var MAX_ROWS = 20;
  document.querySelectorAll('.wh-table-controls').forEach(function (box) {
    var table = box.querySelector('table.wh-table');
    var add = box.querySelector('[data-table-add]');
    if (!table || !add) return;
    add.addEventListener('click', function () {
      var rows = table.querySelectorAll('tbody tr');
      if (!rows.length) return;
      if (rows.length >= MAX_ROWS) {
        add.disabled = true;
        add.textContent = '已经 ' + MAX_ROWS + ' 行，再多请分开交';
        return;
      }
      var last = rows[rows.length - 1];
      var fromRow = rows.length - 1;
      var nextRow = rows.length;
      var clone = last.cloneNode(true);
      clone.setAttribute('data-row', String(nextRow));
      clone.querySelectorAll('input, select, textarea, label').forEach(function (el) {
        ['name', 'id', 'for'].forEach(function (attr) {
          var value = el.getAttribute(attr);
          if (!value) return;
          el.setAttribute(attr, value
            .split('@' + fromRow).join('@' + nextRow)
            .split('-r' + fromRow).join('-r' + nextRow));
        });
        if (el.tagName === 'INPUT' || el.tagName === 'TEXTAREA') el.value = '';
        if (el.tagName === 'SELECT') el.selectedIndex = 0;
      });
      last.after(clone);
    });
  });
})();
