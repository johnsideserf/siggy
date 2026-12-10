// siggy docs: page chrome on top of mdBook.
//  - light/dark mode (stored choice, else the OS preference)
//  - title bar: logo, wordmark and the current page as a #channel
//  - terminal title bars on code blocks, named after their language
//  - prev/next links and a status line under each page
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

    function statusLine(main) {
        var bar = el('div', 'siggy-status');
        bar.setAttribute('aria-hidden', 'true');
        bar.appendChild(el('span', 'mode', '[DOCS]'));
        var conn = el('span');
        conn.appendChild(el('span', 'dot', '\u25cf '));
        conn.appendChild(document.createTextNode('siggy.chat'));
        bar.appendChild(conn);
        var page = linkText(activeChapter());
        if (page) bar.appendChild(el('span', 'chan', channelName(page)));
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

    document.addEventListener('DOMContentLoaded', function () {
        tidySidebar();
        addToggle();
        brandTitle();
        labelCodeBlocks();
        var main = document.querySelector('#mdbook-content main');
        if (main) {
            pager(main);
            statusLine(main);
        }
    });
})();
