// Mermaid diagram rendering for siggy docs
// Finds ```mermaid code blocks and renders them client-side.
(function () {
    'use strict';

    // Theme-aware config using CSS custom properties
    function getMermaidTheme() {
        var style = getComputedStyle(document.documentElement);
        var isDark = document.documentElement.getAttribute('data-irc-mode') === 'dark';
        return {
            theme: 'base',
            themeVariables: {
                // backgrounds
                primaryColor: isDark ? '#252e4a' : '#e2e7f0',
                primaryBorderColor: isDark ? '#6b8ed0' : '#5b7ec0',
                primaryTextColor: isDark ? '#d8dde8' : '#1e2640',
                secondaryColor: isDark ? '#2c3553' : '#d8dfe9',
                secondaryBorderColor: isDark ? '#354060' : '#a8b2c4',
                secondaryTextColor: isDark ? '#d8dde8' : '#1e2640',
                tertiaryColor: isDark ? '#1e2640' : '#edf0f5',
                tertiaryBorderColor: isDark ? '#354060' : '#a8b2c4',
                tertiaryTextColor: isDark ? '#d8dde8' : '#1e2640',
                // notes & labels
                noteBkgColor: isDark ? '#2c3553' : '#dce2ec',
                noteTextColor: isDark ? '#d8dde8' : '#1e2640',
                noteBorderColor: isDark ? '#354060' : '#a8b2c4',
                // lines & arrows
                lineColor: isDark ? '#6b8ed0' : '#5b7ec0',
                textColor: isDark ? '#d8dde8' : '#1e2640',
                // sequence diagram
                actorBkg: isDark ? '#252e4a' : '#d8dfe9',
                actorBorder: isDark ? '#6b8ed0' : '#5b7ec0',
                actorTextColor: isDark ? '#d8dde8' : '#1e2640',
                actorLineColor: isDark ? '#8090a8' : '#4a5570',
                signalColor: isDark ? '#d8dde8' : '#1e2640',
                signalTextColor: isDark ? '#d8dde8' : '#1e2640',
                labelBoxBkgColor: isDark ? '#2c3553' : '#d8dfe9',
                labelBoxBorderColor: isDark ? '#6b8ed0' : '#5b7ec0',
                labelTextColor: isDark ? '#d8dde8' : '#1e2640',
                loopTextColor: isDark ? '#d8dde8' : '#1e2640',
                activationBkgColor: isDark ? '#354060' : '#c8d0dc',
                activationBorderColor: isDark ? '#6b8ed0' : '#5b7ec0',
                sequenceNumberColor: '#ffffff',
                // flowchart
                nodeBorder: isDark ? '#6b8ed0' : '#5b7ec0',
                clusterBkg: isDark ? '#1e2640' : '#edf0f5',
                clusterBorder: isDark ? '#354060' : '#a8b2c4',
                defaultLinkColor: isDark ? '#6b8ed0' : '#5b7ec0',
                titleColor: isDark ? '#8ba5d5' : '#2c3553',
                // light: the diagram panel's own fill (--s-bg-subtle), so labels don't sit in a box
                edgeLabelBackground: isDark ? '#1e2640' : '#f1f4f9',
                // font
                fontFamily: "'IBM Plex Mono', 'Cascadia Code', 'Consolas', monospace",
                fontSize: '13px',
            }
        };
    }

    // ── accessible names (WCAG 1.1.1) ────────────────────────
    // A diagram whose source sets accTitle / accDescr gets those from
    // mermaid itself (a <title> / <desc> on the svg). Any other diagram
    // container becomes role="img", named after the heading it sits
    // under and the kind of diagram, e.g. "Startup sequence, sequence
    // diagram"; the svg inside is aria-hidden so its labels aren't read
    // a second time, one text node at a time.
    var KINDS = {
        graph: 'flowchart', flowchart: 'flowchart',
        sequencediagram: 'sequence diagram', classdiagram: 'class diagram',
        statediagram: 'state diagram', 'statediagram-v2': 'state diagram',
        erdiagram: 'entity relationship diagram', gantt: 'Gantt chart',
        pie: 'pie chart', mindmap: 'mind map', timeline: 'timeline',
        gitgraph: 'git graph', journey: 'user journey'
    };

    function hasAccText(source) {
        return /^\s*acc(Title|Descr)\b/m.test(source);
    }

    // The first line that isn't front matter, a directive or a comment.
    function diagramKind(source) {
        var lines = source.split('\n');
        var inFront = false;
        for (var i = 0; i < lines.length; i++) {
            var l = lines[i].trim();
            if (l === '---') { inFront = !inFront; continue; }
            if (inFront || !l || /^%%/.test(l)) continue;
            return KINDS[l.split(/\s+/)[0].toLowerCase()] || 'diagram';
        }
        return 'diagram';
    }

    function frontMatterTitle(source) {
        var m = /^\s*---\s*\n([\s\S]*?)\n\s*---/.exec(source);
        var t = m && /^\s*title:\s*(.+)$/m.exec(m[1]);
        return t ? t[1].trim().replace(/^["']|["']$/g, '') : '';
    }

    // Text of the nearest heading above the diagram, else the page's h1.
    function headingFor(node) {
        var all = document.querySelectorAll('#mdbook-content main h1, #mdbook-content main h2, #mdbook-content main h3, #mdbook-content main h4');
        var best = null;
        for (var i = 0; i < all.length; i++) {
            if (all[i].compareDocumentPosition(node) & Node.DOCUMENT_POSITION_FOLLOWING) best = all[i];
        }
        return best ? best.textContent.trim() : (document.title || '').split(' - ')[0];
    }

    function labelContainer(container, source) {
        if (hasAccText(source)) return;
        var title = frontMatterTitle(source) || headingFor(container);
        var kind = diagramKind(source);
        container.setAttribute('role', 'img');
        container.setAttribute('aria-label', title ? title + ', ' + kind : kind);
    }

    // After each (re-)render: hide the svg if its container is labelled.
    function hideSvgs() {
        document.querySelectorAll('.mermaid-diagram[role="img"] > svg').forEach(function (svg) {
            svg.setAttribute('aria-hidden', 'true');
        });
    }

    function run() {
        var p = mermaid.run({ querySelector: '.mermaid-diagram' });
        if (p && typeof p.then === 'function') p.then(hideSvgs, hideSvgs);
        else hideSvgs();
    }

    function renderDiagrams() {
        var blocks = document.querySelectorAll('pre > code.language-mermaid');
        if (!blocks.length) return;

        // Load mermaid from CDN
        var script = document.createElement('script');
        script.src = 'https://cdn.jsdelivr.net/npm/mermaid@11/dist/mermaid.min.js';
        script.onload = function () {
            mermaid.initialize(Object.assign({ startOnLoad: false }, getMermaidTheme()));

            blocks.forEach(function (codeEl, i) {
                var pre = codeEl.parentElement;
                var container = document.createElement('div');
                container.className = 'mermaid-diagram';
                container.id = 'mermaid-diagram-' + i;
                container.textContent = codeEl.textContent;
                // keep the source: once rendered, textContent is the SVG's text
                container.setAttribute('data-mermaid-source', codeEl.textContent);
                pre.parentElement.replaceChild(container, pre);
                labelContainer(container, codeEl.textContent);
            });

            run();
        };
        document.head.appendChild(script);
    }

    // Re-render on dark mode toggle
    var observer = new MutationObserver(function (mutations) {
        mutations.forEach(function (m) {
            if (m.attributeName === 'data-irc-mode') {
                var diagrams = document.querySelectorAll('.mermaid-diagram');
                if (diagrams.length && typeof mermaid !== 'undefined') {
                    mermaid.initialize(Object.assign({ startOnLoad: false }, getMermaidTheme()));
                    diagrams.forEach(function (el) {
                        // Clear rendered SVG, re-render from data attribute
                        var source = el.getAttribute('data-mermaid-source') || el.textContent;
                        el.removeAttribute('data-processed');
                        el.textContent = source;
                    });
                    run();
                }
            }
        });
    });

    document.addEventListener('DOMContentLoaded', function () {
        renderDiagrams();
        observer.observe(document.documentElement, { attributes: true });
    });
})();
