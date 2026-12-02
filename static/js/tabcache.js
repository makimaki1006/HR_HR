// 2026-09-11: キャッシュ再生のあとに htmx.process() を呼ぶようにした。
// DOMParser + adoptNode で #content を差し替えたあと、合成した htmx:afterSettle を
// 投げるだけだったので、再生された中身の hx-get が htmx に登録されていなかった。
// htmx は afterSettle イベントでは要素を登録しない（登録するのは process だけ）。
// 登録されていない <a hx-get href> は素のリンクとして働くので、クリックすると
// ページ全体が遷移する。実測（2026-09-11、採用市場の職種一覧）:
//   サーバから来た一覧のリンク … htmx-internal-data=true  → document リクエスト 0 件
//   キャッシュ再生された一覧   … htmx-internal-data=false → document リクエスト 2 件
//     (/tab/indeed/title?name=一般事務 → /?tab=... へリダイレクト)
//   window に置いた目印がクリック後に消える＝ページが作り直されている
// 機能は壊れない（?tab= の復元経路を通って正しいページには着く）が、画面が
// 作り直され、document を 2 回取り直し、ページ内の状態が失われる。
// tabcache が効く全タブで起きる。
// 呼ぶ位置は afterSettle を投げる前。htmx 本来の swap も 登録 → afterSettle の順。
// 2026-09-10: 保存キーを「active なタブボタンの hx-get」から「実際のリクエスト URL」に変更。
// 参照側は e.detail.path（リクエスト URL）で引いているのに保存側だけボタンを見ていたため、
// 職種辞典で詳細 /tab/driver/123 を開くと active は /tab/driver のままで、
// 詳細ページの HTML が /tab/driver のキーに入っていた。その後 /tab/driver を素で開くと詳細が出る。
!function(){"use strict";function e(e,t){var n=document.createElement("div");return n.className="skeleton skeleton-card",n.style.height=e,t&&(n.style.width=t),n}var t={"/tab/jobmap":"map","/tab/competitive":"table"};window.showTabSkeleton=function(n){var a=document.getElementById("content");if(a){for(;a.firstChild;)a.removeChild(a.firstChild);var r=t[n]||"default";a.appendChild(function(t){var n=document.createElement("div");if(n.className="space-y-6",n.appendChild(e("24px","200px")),"map"===t)n.appendChild(e("500px"));else if("table"===t)n.appendChild(e("56px")),n.appendChild(e("400px"));else{var a=document.createElement("div");a.className="grid-stats";for(var r=0;r<4;r++)a.appendChild(e("88px"));n.appendChild(a);var i=document.createElement("div");i.className="grid-charts";for(var d=0;d<2;d++)i.appendChild(e("360px"));n.appendChild(i)}return n}(r))}};
var cache = new Map();

function cacheable(detail, path) {
    return detail.target === document.getElementById('content') &&
        path && path.startsWith('/tab/') && !['/tab/jobmap', '/tab/indeed'].includes(path) &&
        !detail.elt.closest('[hx-push-url]');
}

function keyFor(path) {
    function checked(selector) {
        return Array.from(document.querySelectorAll(selector), function(input) { return input.value; }).sort().join('+');
    }
    var pref = document.getElementById('pref-select');
    var muni = document.getElementById('muni-select');
    return [path, checked('.ind-major-cb:checked'), checked('.ind-sub-cb:checked'),
        pref ? pref.value : '', muni ? muni.value : ''].join('::');
}

document.body.addEventListener('htmx:configRequest', function(event) {
    var detail = event.detail;
    if (!cacheable(detail, detail.path)) return;
    var entry = cache.get(keyFor(detail.path));
    if (!entry || Date.now() - entry.timestamp >= 1800000) return;
    event.preventDefault();
    var content = detail.target;
    if (window.echarts) {
        content.querySelectorAll('.echart').forEach(function(node) {
            var chart = echarts.getInstanceByDom(node);
            if (chart) chart.dispose();
        });
    }
    var parsed = new DOMParser().parseFromString(entry.html, 'text/html');
    content.replaceChildren(...parsed.body.childNodes);
    htmx.process(content);
    content.dispatchEvent(new CustomEvent('tabcache:restore', {detail: {path: detail.path}}));
    content.dispatchEvent(new CustomEvent('htmx:afterSettle', {bubbles: true, detail: {target: content}}));
});

document.body.addEventListener('htmx:beforeSwap', function(event) {
    var detail = event.detail;
    var config = detail.requestConfig;
    if (event.defaultPrevented || !detail.shouldSwap || !detail.serverResponse ||
        !config || !cacheable(config, config.path)) return;
    cache.set(keyFor(config.path), {html: detail.serverResponse, timestamp: Date.now()});
});

window.clearTabCache = function() { cache.clear(); };
}();
