// siggy docs: page chrome on top of mdBook.
//  - light/dark mode (stored choice, else the OS preference)
//  - title bar: logo, wordmark and the current page as a #channel
//  - terminal title bars on code blocks, named after their language
//  - prev/next links and a status line under each page
//  - opt-in accordion sections for long pages (changelog, roadmap)
//  - a tidier on-this-page list in the sidebar
(function () {
    'use strict';

    var STORAGE_KEY = 'irc-dark-mode';
    var root = document.documentElement;
    var media = window.matchMedia ? window.matchMedia('(prefers-color-scheme: dark)') : null;

    // ── light / dark ─────────────────────────────────────────
    function storedChoice() {
        try {
            var v = localStorage.getItem(STORAGE_KEY);
            return v === 'true' ? true : v === 'false' ? false : null;
        } catch (e) {
            return null;
        }
    }

    function isDark() {
        var stored = storedChoice();
        if (stored !== null) return stored;
        return !!(media && media.matches);
    }

    function applyMode(dark) {
        root.setAttribute('data-irc-mode', dark ? 'dark' : 'light');
    }

    applyMode(isDark());
    root.classList.add('siggy-js');

    if (media && media.addEventListener) {
        media.addEventListener('change', function () {
            if (storedChoice() === null) {
                applyMode(isDark());
                updateToggle();
            }
        });
    }

    var SUN = '<svg viewBox="0 0 24 24" aria-hidden="true"><circle cx="12" cy="12" r="4"/><path d="M12 2v2M12 20v2M4.93 4.93l1.41 1.41M17.66 17.66l1.41 1.41M2 12h2M20 12h2M4.93 19.07l1.41-1.41M17.66 6.34l1.41-1.41"/></svg>';
    var MOON = '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M21 12.79A9 9 0 1 1 11.21 3 7 7 0 0 0 21 12.79z"/></svg>';
    var toggle = null;

    function updateToggle() {
        if (!toggle) return;
        var dark = isDark();
        toggle.innerHTML = dark ? SUN : MOON;
        toggle.title = dark ? 'Switch to light mode' : 'Switch to dark mode';
        toggle.setAttribute('aria-label', toggle.title);
    }

    function addToggle() {
        toggle = document.createElement('button');
        toggle.className = 'icon-button irc-dark-toggle';
        toggle.type = 'button';
        toggle.addEventListener('click', function () {
            var dark = !isDark();
            try {
                localStorage.setItem(STORAGE_KEY, dark ? 'true' : 'false');
            } catch (e) { /* ignore */ }
            applyMode(dark);
            updateToggle();
        });
        updateToggle();
        var left = document.querySelector('.left-buttons');
        if (left) left.appendChild(toggle);
    }

    // ── helpers ──────────────────────────────────────────────
    function rootPath() {
        return typeof path_to_root === 'string' ? path_to_root : '';
    }

    function activeChapter() {
        return document.querySelector('#mdbook-sidebar .chapter a.active');
    }

    function linkText(a) {
        if (!a) return '';
        var clone = a.cloneNode(true);
        var num = clone.querySelector('strong');
        if (num) num.remove();
        return clone.textContent.trim();
    }

    function channelName(title) {
        return '#' + title.toLowerCase().replace(/&/g, 'and').replace(/[^a-z0-9]+/g, '-').replace(/^-|-$/g, '');
    }

    function el(tag, cls, text) {
        var e = document.createElement(tag);
        if (cls) e.className = cls;
        if (text) e.textContent = text;
        return e;
    }

    // ── keyboard and screen-reader fixes ─────────────────────
    // Skip link (WCAG 2.4.1): the first tab stop, ahead of the title bar
    // and ~30 sidebar links. Visually hidden until focused (see the CSS).
    // It moves focus into <main> without touching location.hash, so a
    // deep link in the URL survives.
    function skipLink() {
        var main = document.querySelector('#mdbook-content main');
        if (!main || !document.body) return;
        if (!main.id) main.id = 'siggy-main';
        main.setAttribute('tabindex', '-1');
        var a = el('a', 'siggy-skip', 'Skip to content');
        a.href = '#' + main.id;
        a.addEventListener('click', function (e) {
            e.preventDefault();
            main.focus();
        });
        document.body.insertBefore(a, document.body.firstChild);
    }

    // mdBook's sidebar toggle is a <label> for a hidden checkbox, with
    // aria-label and aria-expanded (not allowed on a label) and no tab
    // stop or key handling. As role="button" both attributes are valid;
    // Enter / Space click the label, which flips the checkbox, and
    // book.js takes it from there.
    function sidebarToggleButton() {
        var t = document.getElementById('mdbook-sidebar-toggle');
        if (!t || t.tagName !== 'LABEL') return;
        t.setAttribute('role', 'button');
        t.setAttribute('tabindex', '0');
        t.addEventListener('keydown', function (e) {
            if (e.altKey || e.ctrlKey || e.metaKey) return;
            if (e.key === 'Enter' || e.key === ' ' || e.key === 'Spacebar') {
                e.preventDefault();
                t.click();
            }
        });
    }

    // Scrollable regions (WCAG 2.1.1): a code block, table or install
    // line that overflows sideways gets a tab stop, so it can be scrolled
    // with the arrow keys, and a name for that stop. Re-checked whenever
    // the layout may have changed; only attributes added here are removed.
    var SCROLLERS = [
        ['.content pre', function (pre) {
            // code.hljs is the scroller when highlight.js styled it,
            // else the <pre> itself
            var code = pre.querySelector(':scope > code');
            return code && overflows(code) ? code : pre;
        }, function (pre) {
            var lang = pre.getAttribute('data-lang');
            return lang ? lang + ' code' : 'code';
        }],
        ['.content .table-wrapper', null, function () { return 'table'; }],
        ['.content .siggy-hero .install', null, function () { return 'install command'; }]
    ];

    function overflows(node) {
        return node.scrollWidth > node.clientWidth + 1;
    }

    function markScroller(node, label) {
        if (node.hasAttribute('data-siggy-scroll')) {
            node.setAttribute('aria-label', label);
            return;
        }
        // leave alone anything that already has its own tab stop or role
        if (node.hasAttribute('tabindex') || node.hasAttribute('role')) return;
        node.setAttribute('data-siggy-scroll', '');
        node.setAttribute('tabindex', '0');
        node.setAttribute('role', 'region');
        node.setAttribute('aria-label', label);
    }

    function unmarkScroller(node) {
        if (!node.hasAttribute('data-siggy-scroll')) return;
        if (document.activeElement === node) return;  // don't yank focus
        node.removeAttribute('data-siggy-scroll');
        node.removeAttribute('tabindex');
        node.removeAttribute('role');
        node.removeAttribute('aria-label');
    }

    function updateScrollRegions() {
        SCROLLERS.forEach(function (s) {
            each(document.querySelectorAll(s[0]), function (box) {
                var target = s[1] ? s[1](box) : box;
                // a stale mark can sit on the other candidate (pre vs code)
                each(box.querySelectorAll('[data-siggy-scroll]'), function (n) {
                    if (n !== target) unmarkScroller(n);
                });
                if (box !== target) unmarkScroller(box);
                if (overflows(target)) markScroller(target, s[2](box));
                else unmarkScroller(target);
            });
        });
    }

    var scrollTimer = null;
    function scheduleScrollRegions() {
        clearTimeout(scrollTimer);
        scrollTimer = setTimeout(updateScrollRegions, 150);
    }

    function watchScrollRegions() {
        updateScrollRegions();
        window.addEventListener('resize', scheduleScrollRegions);
        window.addEventListener('load', scheduleScrollRegions);
        // a folded accordion section has no width until it opens
        document.addEventListener('toggle', scheduleScrollRegions, true);
        if (document.fonts && document.fonts.ready) document.fonts.ready.then(scheduleScrollRegions);
        var main = document.querySelector('#mdbook-content main');
        if (!main) return;
        // the sidebar opening or closing can narrow <main> without a resize
        if (window.ResizeObserver) new ResizeObserver(scheduleScrollRegions).observe(main);
        // book.js turns ← / → on the document into previous / next page;
        // inside a focused scroll region they must scroll it instead
        main.addEventListener('keydown', function (e) {
            if (e.key !== 'ArrowLeft' && e.key !== 'ArrowRight') return;
            if (e.target.hasAttribute && e.target.hasAttribute('data-siggy-scroll')) e.stopPropagation();
        });
    }

    // ── title bar ────────────────────────────────────────────
    function brandTitle() {
        var title = document.querySelector('.menu-bar h1.menu-title');
        if (!title) return;
        var brand = el('a', 'siggy-brand');
        brand.href = rootPath() + 'index.html';
        var img = document.createElement('img');
        img.src = rootPath() + 'siggy-icon.png';
        img.alt = '';
        brand.appendChild(img);
        brand.appendChild(document.createTextNode('siggy'));
        title.textContent = '';
        title.appendChild(brand);

        var page = linkText(activeChapter());
        if (page && page !== 'Introduction') {
            var crumb = el('span', 'siggy-crumb');
            crumb.appendChild(document.createTextNode('/ '));
            crumb.appendChild(el('b', null, channelName(page)));
            title.appendChild(crumb);
        }
    }

    // ── code blocks ──────────────────────────────────────────
    var LANGS = {
        sh: 'shell', bash: 'shell', shell: 'shell', zsh: 'shell', console: 'shell',
        powershell: 'powershell', ps1: 'powershell', pwsh: 'powershell',
        toml: 'toml', json: 'json', rust: 'rust', rs: 'rust', yaml: 'yaml', yml: 'yaml',
        sql: 'sql', diff: 'diff', ini: 'ini', python: 'python', py: 'python'
    };

    function labelCodeBlocks() {
        var blocks = document.querySelectorAll('.content pre > code');
        Array.prototype.forEach.call(blocks, function (code) {
            var m = /(?:^|\s)language-([\w+-]+)/.exec(code.className);
            if (!m) return;
            var lang = m[1].toLowerCase();
            if (lang === 'mermaid' || lang === 'text' || lang === 'plain' || lang === 'txt') return;
            code.parentElement.setAttribute('data-lang', LANGS[lang] || lang);
        });
    }

    // ── prev / next + status line ────────────────────────────
    function sidebarTitleFor(href) {
        var target = new URL(href, location.href).pathname;
        var links = document.querySelectorAll('#mdbook-sidebar .chapter a');
        for (var i = 0; i < links.length; i++) {
            if (new URL(links[i].getAttribute('href'), location.href).pathname === target) {
                return linkText(links[i]);
            }
        }
        return '';
    }

    function pager(main) {
        var prev = document.querySelector('.nav-wide-wrapper a[rel~="prev"]');
        var next = document.querySelector('.nav-wide-wrapper a[rel~="next"]');
        if (!prev && !next) return;
        var nav = el('nav', 'siggy-pager');
        nav.setAttribute('aria-label', 'Previous and next page');
        [[prev, 'prev', '\u2190 previous'], [next, 'next', 'next \u2192']].forEach(function (p) {
            if (!p[0]) return;
            var a = el('a', p[1]);
            a.href = p[0].getAttribute('href');
            a.rel = p[1];
            a.appendChild(el('small', null, p[2]));
            a.appendChild(el('span', null, sidebarTitleFor(a.href) || p[0].title));
            nav.appendChild(a);
        });
        main.appendChild(nav);
    }

    // The "[DOCS] ● siggy.chat #channel" part is decoration and hidden
    // from assistive tech; the edit link stays exposed and focusable (an
    // aria-hidden subtree must not hold focusable content).
    function statusLine(main) {
        var bar = el('div', 'siggy-status');
        function deco(node) {
            node.setAttribute('aria-hidden', 'true');
            bar.appendChild(node);
        }
        deco(el('span', 'mode', '[DOCS]'));
        var conn = el('span');
        conn.appendChild(el('span', 'dot', '\u25cf '));
        conn.appendChild(document.createTextNode('siggy.chat'));
        deco(conn);
        var page = linkText(activeChapter());
        if (page) deco(el('span', 'chan', channelName(page)));
        var edit = document.querySelector('.right-buttons a[rel="edit"]');
        if (edit) {
            var a = el('a', null, 'edit this page \u2197');
            a.href = edit.href;
            bar.appendChild(a);
        }
        main.appendChild(bar);
    }

    // ── sidebar ──────────────────────────────────────────────
    // The CSS hides chapter numbers ("1.") and prefixes a "#"; drop the
    // space mdBook leaves after the number so the names line up.
    function tidySidebar() {
        var nums = document.querySelectorAll('#mdbook-sidebar .chapter-item > .chapter-link-wrapper > a > strong');
        Array.prototype.forEach.call(nums, function (n) {
            var t = n.nextSibling;
            if (t && t.nodeType === 3) t.nodeValue = t.nodeValue.replace(/^\s+/, '');
        });
    }

    // ── accordions ───────────────────────────────────────────
    // Opt-in per page: an empty <div class="siggy-accordion"> above the
    // first "##" folds every h2 after it, plus everything up to the next
    // h2, into a <details>; the h2 itself becomes the <summary>, keeping
    // its id so deep links (changelog.html#v1160) still land.
    //   data-open="N"        the first N sections start open
    //   data-open="id id"    the sections with these h2 ids start open
    //   data-count           show "(N)" list items next to each heading
    // This runs as soon as the script loads, before DOMContentLoaded, so
    // toc.js builds the sidebar from the folded page. Without JS (or on
    // GitHub) the div renders as nothing and the page stays expanded.
    var sections = [];
    var TOOLBAR_MIN = 3;  // expand / collapse all only above this many sections

    function each(list, fn) {
        Array.prototype.forEach.call(list, fn);
    }

    function targetOf(hash) {
        if (!hash || hash.length < 2) return null;
        var id = hash.slice(1);
        try { id = decodeURIComponent(id); } catch (e) { /* keep it raw */ }
        return document.getElementById(id);
    }

    // Opens the section holding `node`; true if it was closed.
    function reveal(node) {
        var d = node && node.closest ? node.closest('details.siggy-section') : null;
        if (!d || d.open) return false;
        d.open = true;
        return true;
    }

    function setAll(open) {
        each(sections, function (d) { d.open = open; });
    }

    // Top-level list items only, so nested sub-lists don't inflate it.
    function countItems(section) {
        var n = 0;
        each(section.querySelectorAll('li'), function (li) {
            if (!li.parentElement.closest('li')) n++;
        });
        return n;
    }

    // h3..h6 inside a section lose their a.header (the heading keeps its
    // id): toc.js only lists headings whose first child is a link, so the
    // sidebar shows just the h2s, and a hidden heading (zero rect in a
    // closed section) is never taken for the "current" one.
    function unlinkSubheadings(section) {
        each(section.querySelectorAll('h3, h4, h5, h6'), function (h) {
            var a = h.firstElementChild;
            if (!a || a.tagName !== 'A' || !a.classList.contains('header')) return;
            while (a.firstChild) h.insertBefore(a.firstChild, a);
            h.removeChild(a);
        });
    }

    // Each section's h2 sits inside its <summary>, so its a.header is a
    // link inside a control (axe: nested-interactive; tabindex -1 doesn't
    // hide it from assistive tech). toc.js only lists headings whose
    // first child is a link, so the link has to stay until toc.js has
    // built the sidebar; it is unwrapped on DOMContentLoaded, from a
    // listener added after toc.js's. The h2 keeps its id, and toc.js
    // tracks the h2 elements themselves, so deep links, the sidebar
    // entries and the current-header highlight keep working.
    function unlinkSummaryHeadings() {
        sections.forEach(function (d) {
            var h2 = d.firstElementChild && d.firstElementChild.querySelector(':scope > h2');
            var a = h2 && h2.firstElementChild;
            if (!a || a.tagName !== 'A' || !a.classList.contains('header')) return;
            while (a.firstChild) h2.insertBefore(a.firstChild, a);
            h2.removeChild(a);
        });
    }

    function accordionToolbar(marker) {
        marker.setAttribute('role', 'group');
        marker.setAttribute('aria-label', 'Sections on this page');
        marker.appendChild(el('span', 'siggy-acc-info', sections.length + ' sections'));
        // the two buttons stay on one line; the count wraps above them
        var buttons = el('span', 'siggy-acc-buttons');
        [['[+] expand all', true], ['[−] collapse all', false]].forEach(function (b) {
            var btn = el('button', 'siggy-acc-btn', b[0]);
            btn.type = 'button';
            btn.addEventListener('click', function () { setAll(b[1]); });
            buttons.appendChild(btn);
        });
        marker.appendChild(buttons);
    }

    function buildAccordion(marker) {
        var spec = (marker.getAttribute('data-open') || '').trim();
        var openFirst = /^\d+$/.test(spec) ? parseInt(spec, 10) : -1;
        var openIds = openFirst < 0 && spec ? spec.split(/\s+/) : [];
        var withCount = marker.hasAttribute('data-count');

        var nodes = [];
        for (var n = marker.nextSibling; n; n = n.nextSibling) nodes.push(n);

        var current = null;
        nodes.forEach(function (node) {
            if (node.nodeType === 1 && node.tagName === 'H2') {
                current = el('details', 'siggy-section');
                current.open = openFirst >= 0 ? sections.length < openFirst
                    : openIds.indexOf(node.id) !== -1;
                node.parentNode.insertBefore(current, node);
                var summary = document.createElement('summary');
                summary.appendChild(node);
                current.appendChild(summary);
                // the summary is the one tab stop; the link inside it is
                // inert (pointer-events: none in the CSS) so a click toggles
                var link = node.querySelector('a.header');
                if (link) link.tabIndex = -1;
                sections.push(current);
            } else if (current) {
                current.appendChild(node);
            }
        });

        sections.forEach(function (d) {
            unlinkSubheadings(d);
            if (!withCount) return;
            var count = countItems(d);
            if (count) d.firstElementChild.appendChild(el('span', 'siggy-section-count', '(' + count + ')'));
        });

        // a toolbar for two or three sections is just noise
        if (sections.length > TOOLBAR_MIN) accordionToolbar(marker);
    }

    // Search results link to page.html?highlight=words#anchor; searcher.js
    // wraps the hits in <mark>. Open every section that holds one, now and
    // for marks added a little later (until shortly after load).
    function openMarkedSections(main) {
        function openMarked() {
            each(main.querySelectorAll('mark'), reveal);
        }
        openMarked();
        if (!window.MutationObserver) return;
        var mo = new MutationObserver(openMarked);
        mo.observe(main, { childList: true, subtree: true });
        window.addEventListener('load', function () {
            setTimeout(function () { mo.disconnect(); }, 2000);
        });
    }

    function initAccordion() {
        if (/(^|\/)print\.html$/.test(location.pathname)) return;
        var marker = document.querySelector('#mdbook-content main > .siggy-accordion');
        if (!marker) return;
        buildAccordion(marker);
        if (!sections.length) return;

        // Deep link on load: the browser may already have scrolled to the
        // fully expanded page, so open the target and scroll again.
        var target = targetOf(location.hash);
        if (target && marker.parentNode.contains(target)) {
            reveal(target);
            requestAnimationFrame(function () { target.scrollIntoView(); });
        }

        window.addEventListener('hashchange', function () {
            var t = targetOf(location.hash);
            if (reveal(t)) t.scrollIntoView();
        });

        // Same-page links (sidebar entries, #anchors in the text): open the
        // target before the browser scrolls to it. Clicking the entry whose
        // hash is already current fires no hashchange, hence this.
        document.addEventListener('click', function (e) {
            var a = e.target.closest ? e.target.closest('a[href^="#"]') : null;
            if (a) reveal(targetOf(a.getAttribute('href')));
        }, true);

        if (/[?&]highlight=/.test(location.search)) openMarkedSections(marker.parentNode);

        // Print everything, then put the page back as it was.
        var printState = null;
        window.addEventListener('beforeprint', function () {
            printState = sections.map(function (d) { return d.open; });
            setAll(true);
        });
        window.addEventListener('afterprint', function () {
            if (!printState) return;
            sections.forEach(function (d, i) { d.open = printState[i]; });
            printState = null;
        });
    }

    initAccordion();

    // ── sidebar: on-this-page ────────────────────────────────
    // toc.js builds .on-this-page on DOMContentLoaded and keeps
    // a.current-header up to date on scroll. Its listeners were added in
    // <head>, so ours (added here) always run after it.
    //  - every page: sub-headings show only under the h2 holding the
    //    current header (li.siggy-open)
    //  - accordion pages with more than FOLD_MIN sections: entries past
    //    the first FOLD_KEEP fold under one "N more" toggle, which opens
    //    by itself when the current header or the URL's #target is in it
    var FOLD_MIN = 8;
    var FOLD_KEEP = 6;
    var lastAutoOpen = null;

    function onThisPageList() {
        var otp = document.querySelector('#mdbook-sidebar .on-this-page');
        var ol = otp && otp.firstElementChild;
        return ol && ol.tagName === 'OL' ? ol : null;
    }

    // The top-level <li> (an h2 entry) that holds `node`.
    function topItem(node, ol) {
        var li = node.closest('li');
        while (li && li.parentElement !== ol) li = li.parentElement.closest('li');
        return li;
    }

    function setMore(ol, open) {
        ol.classList.toggle('siggy-more-open', open);
        var btn = ol.querySelector(':scope > li.siggy-more button');
        if (btn) btn.setAttribute('aria-expanded', open ? 'true' : 'false');
    }

    function foldLongToc() {
        var ol = onThisPageList();
        if (!ol || sections.length <= FOLD_MIN) return;
        var items = Array.prototype.filter.call(ol.children, function (li) { return li.tagName === 'LI'; });
        if (items.length <= FOLD_MIN) return;
        var folded = items.slice(FOLD_KEEP);
        folded.forEach(function (li) { li.classList.add('siggy-folded'); });

        var more = el('li', 'header-item siggy-more');
        var wrap = el('span', 'chapter-link-wrapper');
        var btn = el('button', 'siggy-more-toggle');
        btn.type = 'button';
        btn.setAttribute('aria-expanded', 'false');
        var chev = el('span', 'siggy-more-chev', '❱');
        chev.setAttribute('aria-hidden', 'true');
        btn.appendChild(chev);
        btn.appendChild(document.createTextNode(folded.length + ' more'));
        btn.addEventListener('click', function () {
            setMore(ol, !ol.classList.contains('siggy-more-open'));
        });
        wrap.appendChild(btn);
        more.appendChild(wrap);
        ol.insertBefore(more, folded[0]);
        ol.classList.add('siggy-foldable');
    }

    function syncSidebar() {
        var ol = onThisPageList();
        if (!ol) return;
        var cur = ol.querySelector('a.current-header');
        var open = cur ? topItem(cur, ol) : null;
        each(ol.children, function (li) {
            li.classList.toggle('siggy-open', li === open);
        });

        if (!ol.classList.contains('siggy-foldable')) return;
        var hashLink = null;
        if (location.hash) {
            each(ol.querySelectorAll('a.header-in-summary'), function (a) {
                if (a.getAttribute('href') === location.hash) hashLink = a;
            });
        }
        // Auto-open once per new link, so a reader who folds it back
        // isn't overruled on the next scroll event.
        [cur, hashLink].forEach(function (a) {
            if (!a || a === lastAutoOpen) return;
            var li = topItem(a, ol);
            if (li && li.classList.contains('siggy-folded')) {
                lastAutoOpen = a;
                setMore(ol, true);
            }
        });
    }

    document.addEventListener('scroll', syncSidebar, { passive: true });
    window.addEventListener('hashchange', syncSidebar);
    // toc.js marks a clicked entry current a couple of frames later
    document.addEventListener('click', function (e) {
        if (e.target.closest && e.target.closest('#mdbook-sidebar .on-this-page a')) {
            setTimeout(syncSidebar, 150);
        }
    });

    // This file loads at the end of <body>, so the title bar and <main>
    // already exist.
    skipLink();
    sidebarToggleButton();

    document.addEventListener('DOMContentLoaded', function () {
        foldLongToc();
        syncSidebar();
        unlinkSummaryHeadings();
        tidySidebar();
        addToggle();
        brandTitle();
        labelCodeBlocks();
        var main = document.querySelector('#mdbook-content main');
        if (main) {
            pager(main);
            statusLine(main);
        }
        watchScrollRegions();
    });
})();
