// OAMS 嵌入 SDK：在托管系统里接住一次性启动令牌和页面上下文。
// 用法：<script src="https://<oams>/static/oams-embed-sdk.js" data-parent="https://<oams>"></script>
// 不使用 window.top，不改变宿主导航；只在父窗口来源匹配时收消息。
(function () {
  if (window.OAMS) return;
  var script = document.currentScript;
  var parentOrigin = (script && script.getAttribute("data-parent")) || "";
  if (!parentOrigin && window.location.ancestorOrigins && window.location.ancestorOrigins.length) {
    parentOrigin = window.location.ancestorOrigins[0];
  }
  var context = null;
  var listeners = [];
  function post(type, detail) {
    var message = Object.assign({ type: type }, detail || {});
    try {
      window.parent.postMessage(message, parentOrigin || "*");
    } catch (error) {}
  }
  window.OAMS = {
    get context() {
      return context;
    },
    onContext: function (fn) {
      listeners.push(fn);
      if (context) fn(context);
    },
    ready: function () {
      post("oams.ready");
    },
    title: function (title) {
      post("oams.title", { title: String(title) });
    },
    dirty: function (value) {
      post("oams.dirty", { dirty: !!value });
    },
    notify: function (message) {
      post("oams.notify", { message: String(message) });
    }
  };
  window.addEventListener("message", function (event) {
    if (parentOrigin && event.origin !== parentOrigin) return;
    var data = event.data;
    if (!data || data.type !== "oams.context") return;
    context = data;
    listeners.forEach(function (fn) {
      try {
        fn(data);
      } catch (error) {}
    });
    window.dispatchEvent(new CustomEvent("oams:context", { detail: data }));
  });
  post("oams.ready");
})();
