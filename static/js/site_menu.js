// 上のメニュー (src/handlers/nav.rs の render_menu / frontend/src/shell/NavBar.tsx) の開閉の補助。
// 開くのは <details> そのものなので、ここは「ほかを押したら閉じる」「Esc」「矢印キー」と、
// メニューを自分で描かない画面への差し込みだけを受け持つ。
(function () {
  'use strict';
  var OPEN = '.sm-nav details.sm-group[open]';

  function groupOf(el) {
    return el && el.closest ? el.closest('.sm-nav details.sm-group') : null;
  }
  function closeAll(except) {
    document.querySelectorAll(OPEN).forEach(function (d) {
      if (d !== except) d.open = false;
    });
  }

  document.addEventListener('click', function (e) {
    var t = e.target;
    // 中の画面を選んだら閉じる (旧シェルのタブは移動せずに差し替わるため)
    closeAll(t && t.closest && t.closest('.sm-item') ? null : groupOf(t));
  });
  document.addEventListener('focusin', function (e) {
    closeAll(groupOf(e.target));
  });
  // 枠 (iframe) の中を押したときは click が届かない
  window.addEventListener('blur', function () {
    closeAll(null);
  });

  document.addEventListener('keydown', function (e) {
    var group = groupOf(e.target) || (e.key === 'Escape' ? document.querySelector(OPEN) : null);
    if (!group) return;
    var summary = group.querySelector('summary');
    if (e.key === 'Escape') {
      if (!group.open) return;
      group.open = false;
      summary.focus();
      e.preventDefault();
      return;
    }
    if (e.key !== 'ArrowDown' && e.key !== 'ArrowUp') return;
    e.preventDefault();
    group.open = true;
    var items = Array.prototype.slice.call(group.querySelectorAll('.sm-item'));
    var at = items.indexOf(document.activeElement);
    var next = e.key === 'ArrowDown' ? at + 1 : at < 0 ? items.length - 1 : at - 1;
    (next < 0 ? summary : items[Math.min(next, items.length - 1)]).focus();
  });

  var slot = document.getElementById('site-menu-slot');
  if (!slot) return;
  // ほかの画面の枠の中で開いているときは、外側にもうメニューがある
  if (window.top !== window.self) {
    slot.remove();
    return;
  }
  function measure() {
    // 画面いっぱいの高さで組む画面 (CRM など) が、メニューの分を引くために使う
    document.documentElement.style.setProperty('--site-menu-h', slot.offsetHeight + 'px');
  }
  measure();
  if (window.ResizeObserver) new ResizeObserver(measure).observe(slot);
  fetch('/api/nav/menu?path=' + encodeURIComponent(location.pathname), { credentials: 'same-origin' })
    .then(function (r) {
      return r.ok && !r.redirected ? r.text() : '';
    })
    .then(function (html) {
      if (html.indexOf('<nav class="sm-nav"') === 0) slot.innerHTML = html;
      else slot.remove();
    })
    .catch(function () {
      slot.remove();
    });
})();
