// SPDX-License-Identifier: AGPL-3.0-only

// Copyright (C) 2025-2026 Nico Wiedemann
//
// This file is part of Stashpad.
// Stashpad is free software: you can redistribute it and/or modify
// it under the terms of the GNU Affero General Public License, version 3,
// as published by the Free Software Foundation.
// This program is distributed in the hope that it will be useful,
// but WITHOUT ANY WARRANTY; without even the implied warranty of
// MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.
// See the GNU Affero General Public License for more details.

import { describe, it, expect } from 'vitest';
import { sanitizeHtml, getTagHue, safeParse } from '../markdown';
import { makeFileRefResolver } from '../file-refs';

describe('markdown utilities', () => {
    describe('safeParse', () => {
        it('should render basic markdown', () => {
            const result = safeParse('**bold** text');
            expect(result).toContain('<strong>bold</strong>');
        });

        it('should highlight @ mentions', () => {
            const result = safeParse('@src/lib/i18n/locales');
            expect(result).toContain('class="ai-mention"');
            expect(result).toContain('@src/lib/i18n/locales');
        });

        it('should highlight @ mentions with special characters', () => {
            const result = safeParse('@path/to/file.ts');
            expect(result).toContain('class="ai-mention"');
            expect(result).toContain('@path/to/file.ts');
        });

        it('should highlight a quoted @ path with spaces as one mention', () => {
            const result = safeParse('See @"docs/release notes.md" first');
            expect(result).toContain('<span class="ai-mention">@"docs/release notes.md"</span>');
        });

        it('should leave sentence punctuation outside an @ mention', () => {
            const result = safeParse('Look at @src/app.ts.');
            expect(result).toContain('<span class="ai-mention">@src/app.ts</span>.');
        });

        it('should turn @ paths into hoverable file chips when a folder is linked', () => {
            const resolve = makeFileRefResolver(['src/app.ts', 'docs/release notes.md']);
            const result = safeParse(
                '@src/app.ts and @src/gone.ts and @"docs/release notes.md"',
                undefined,
                resolve,
            );
            expect(result).toContain(
                '<span class="ai-mention file-ref" data-file-path="src/app.ts" tabindex="0">@src/app.ts</span>',
            );
            expect(result).toContain(
                '<span class="ai-mention file-ref file-ref-unresolved" data-file-path="src/gone.ts" tabindex="0">',
            );
            expect(result).toContain('data-file-path="docs/release notes.md"');
            // No native tooltip left to compete with the preview card.
            expect(result).not.toContain('title="file:');
        });

        it('should keep markup in a path inert in the file chip', () => {
            const result = safeParse('@a<img>.ts', undefined, makeFileRefResolver([]));
            // The serializer leaves `<` unescaped inside an attribute value, so look at what
            // the markup builds rather than at its text: one chip, no element from the path.
            const template = document.createElement('template');
            template.innerHTML = result;
            expect(template.content.querySelector('img')).toBeNull();
            const chip = template.content.querySelector<HTMLElement>('[data-file-path]');
            expect(chip?.dataset.filePath).toBe('a<img>.ts');
            expect(chip?.textContent).toBe('@a<img>.ts');
        });

        it('should highlight @ mentions after whitespace', () => {
            const result = safeParse('Check @src/utils for helpers');
            expect(result).toContain('class="ai-mention"');
            expect(result).toContain('@src/utils');
        });

        it('should highlight / commands when preceded by whitespace', () => {
            const result = safeParse(' /help');
            expect(result).toContain('class="ai-command"');
            expect(result).toContain('/help');
        });

        it('should highlight / commands at start of text', () => {
            const result = safeParse('/search query');
            expect(result).toContain('class="ai-command"');
            expect(result).toContain('/search');
        });

        it('should NOT highlight / in middle of paths (no preceding whitespace)', () => {
            const result = safeParse('src/lib/utils');
            expect(result).not.toContain('class="ai-command"');
        });

        it('should highlight #tags', () => {
            const result = safeParse('#bug-fix');
            expect(result).toContain('class="ai-tag"');
            expect(result).toContain('bug-fix');
        });

        it('should generate tag icons for hashtags', () => {
            const result = safeParse('#urgent');
            expect(result).toContain('<svg');
            expect(result).toContain('--tag-bg:');
        });

        it('should handle code blocks with syntax highlighting', () => {
            const code = '```javascript\nconst x = 42;\n```';
            const result = safeParse(code);
            expect(result).toContain('hljs');
            expect(result).toContain('language-javascript');
        });

        it('should handle multiple markdown features together', () => {
            const text = '**Check** @src/lib for /help and #urgent items';
            const result = safeParse(text);
            expect(result).toContain('<strong>Check</strong>');
            expect(result).toContain('class="ai-mention"');
            expect(result).toContain('class="ai-command"');
            expect(result).toContain('class="ai-tag"');
        });

        it('should recognize hex colors as color badges and NOT as tags', () => {
            const result = safeParse('Use color #302919 or #f00');
            expect(result).toContain('class="ai-color"');
            expect(result).toContain('background-color: #302919');
            expect(result).toContain('background-color: #f00');
            expect(result).not.toContain('class="ai-tag"');
        });

        it('should NOT recognize non-hex hashtags as colors', () => {
            const result = safeParse('#not-a-color and #bad');
            // #bad is a color if we follow Option 1 strictly!
            expect(result).toContain('class="ai-tag"');
            expect(result).toContain('not-a-color');
            expect(result).toContain('class="ai-color"'); // #bad is 3 hex chars
            expect(result).toContain('background-color: #bad');
        });

        it('should NOT recognize partial hex as colors if followed by more word characters', () => {
            const result = safeParse('#abc-tag and #abcdefg');
            expect(result).toContain('class="ai-tag"');
            expect(result).toContain('abc-tag');
            expect(result).toContain('abcdefg');
            expect(result).not.toContain('class="ai-color"');
        });
    });


    describe('tags that are not HTML to us', () => {
        const text = (markdown: string) => {
            const div = document.createElement('div');
            div.innerHTML = safeParse(markdown);
            return div;
        };

        it('shows them as they were typed', () => {
            for (const markdown of [
                'before <instructions>do it</instructions> after',
                'A <title> and the rest',
                'Say <script> and go on',
                'With <style> in it',
                'An <iframe> here',
                'Some <template> there',
                'Vec<String> and a <b',
                '/users/<id>/edit it',
                '<!-- never closed, and more',
            ]) {
                expect(text(markdown).textContent!.trim(), markdown).toBe(markdown);
            }
        });

        it('renders what is between them, at the start of a line too', () => {
            const div = text('<instructions>\n\n- **one**\n- two\n\n</instructions>\n\nend');
            expect(div.textContent).toContain('<instructions>');
            expect(div.textContent).toContain('</instructions>');
            expect(div.querySelectorAll('li')).toHaveLength(2);
            expect(div.querySelector('strong')!.textContent).toBe('one');

            for (const tag of ['title', 'script', 'style', 'iframe', 'template']) {
                const rest = text(`<${tag}>\n\n**still there**`);
                expect(rest.textContent, tag).toContain(`<${tag}>`);
                expect(rest.querySelector('strong'), tag).not.toBeNull();
            }
        });

        it('still renders the ones it knows, and no others inside them', () => {
            const div = text('<details>\n<summary>More</summary>\n<foo>x</foo>\n</details>');
            expect(div.querySelector('details > summary')!.textContent).toBe('More');
            expect(div.textContent).toContain('<foo>x</foo>');
            expect(text('a<br>b').querySelector('br')).not.toBeNull();
            expect(text('<!-- gone -->').textContent!.trim()).toBe('');
        });

        it('never lets one in as markup', () => {
            const div = text('<img src=x onerror=x()>\n\n<a href="javascript:x()">y</a> /<img src=x onerror=x()>');
            expect(div.innerHTML).not.toMatch(/<[^>]*(onerror|javascript)/);
        });
    });

    describe('what gets through', () => {
        const allowed = new Set(['href', 'src', 'alt', 'title', 'target', 'rel', 'class']);
        const address = /^(?:https?:|mailto:|tel:|stash:|data:image\/)/i;

        // `sanitizeHtml` alone, so that nothing the renderer does before it can hide a hole.
        it.each([
            '<script>x()</script>',
            '<iframe src="https://x.test"></iframe>',
            '<object data="x"></object><embed src="x">',
            '<img src="https://x.test/a.png" onerror="x()">',
            '<svg onload="x()"><script>x()</script></svg>',
            '<form action="https://x.test"><input name="a"><button>b</button></form>',
            '<a href="javascript:x()">a</a>',
            '<a href="JaVa&#10;Script:x()">a</a>',
            '<a href="file:///c:/x">a</a>',
            '<a href="data:text/html,<script>x()</script>">a</a>',
            '<a href="//host/share">a</a>',
            '<img src="//host/share.png">',
            '<img src="file://host/share.png">',
            '<p class="fixed inset-0" style="position:fixed" id="app" onclick="x()">a</p>',
            '<style>*{display:none}</style><link rel="stylesheet" href="https://x.test"><base href="https://x.test">',
            '<meta http-equiv="refresh" content="0;url=https://x.test">',
            '<math><mtext><table><mglyph><style><img src=x onerror=x()>',
        ])('is harmless in %s', (html) => {
            const body = new DOMParser().parseFromString(sanitizeHtml(html), 'text/html').body;
            expect(
                body.querySelector(
                    'script, iframe, object, embed, svg, math, form, button, style, link, base, meta',
                ),
            ).toBeNull();
            for (const element of body.querySelectorAll('*')) {
                for (const { name, value } of element.attributes) {
                    expect([...allowed], `${element.tagName} ${name}`).toContain(name);
                    if (name === 'href' || name === 'src') expect(value).toMatch(address);
                    if (name === 'class') expect(value).not.toMatch(/fixed|inset/);
                }
            }
        });

        it('keeps what a stash needs', () => {
            const html = sanitizeHtml('<a href="https://x.test">a</a><img src="data:image/png;base64,AA">');
            expect(html).toContain('href="https://x.test"');
            expect(html).toContain('src="data:image/png;base64,AA"');
        });
    });

    describe('looks', () => {
        it('takes no style and no foreign class from the text', () => {
            const html = safeParse('<span class="fixed inset-0 ai-mention" style="position:fixed">x</span>');
            expect(html).toContain('<span class="ai-mention">x</span>');
            expect(safeParse('<span class="fixed">x</span>')).toContain('<span>x</span>');
        });

        it('keeps the colors of code and tags', () => {
            const html = safeParse('```js\nfunction f() {}\n```\n\n#tag');
            expect(html).toContain('class="hljs language-js"');
            expect(html).toContain('hljs-title function_');
            expect(html).toContain('--tag-bg');
        });
    });

    describe('a text with a great many marks', () => {
        it('is shown as it is, at once', () => {
            for (const piece of ['**a ', '_a ', '*a **b ', '~~a ', 'line **a\n']) {
                const content = piece.repeat(65_536 / piece.length);
                const start = performance.now();
                const html = safeParse(content);
                expect(performance.now() - start, piece).toBeLessThan(2000);
                expect(html).toBe(`<pre>${content}</pre>`);
            }
        });

        it('is rendered in good time below the limit', () => {
            const start = performance.now();
            const html = safeParse('**a '.repeat(1_000));
            expect(performance.now() - start).toBeLessThan(3000);
            expect(html).toContain('<p>');
        });

        it('does not count against a long text', () => {
            for (const markdown of [
                '- **one** thing\n'.repeat(3000),
                '**one** thing\n\n'.repeat(3000),
                'const some_name = 1;\n'.repeat(3000) + '\n**one**',
                '```c\n' + 'char **a;\n'.repeat(3000) + '```\n**one**',
            ]) {
                expect(safeParse(markdown), markdown.slice(0, 20)).toContain('<strong>one</strong>');
            }
        }, 20_000);

        it('is shown as it is when it cannot be rendered', () => {
            const content = '> '.repeat(8_000);
            expect(safeParse(content)).toBe(`<pre>${'&gt; '.repeat(8_000)}</pre>`);
        });
    });

    describe('getTagHue', () => {
        it('should return a number between 0 and 360', () => {
            const hue = getTagHue('#test');
            expect(hue).toBeGreaterThanOrEqual(0);
            expect(hue).toBeLessThan(360);
        });

        it('should return consistent hue for same tag', () => {
            const hue1 = getTagHue('#urgent');
            const hue2 = getTagHue('#urgent');
            expect(hue1).toBe(hue2);
        });

        it('should return different hues for different tags', () => {
            const hue1 = getTagHue('#bug');
            const hue2 = getTagHue('#feature');
            expect(hue1).not.toBe(hue2);
        });

        it('should NOT recognize anchors in URLs as tags', () => {
            const result = safeParse('Check https://example.com#section');
            expect(result).toContain('https://example.com#section');
            expect(result).not.toContain('class="ai-tag"');
        });

        it('should NOT recognize anchors in markdown links as tags', () => {
            const result = safeParse('[link](https://example.com#anchor)');
            expect(result).toContain('href="https://example.com#anchor"');
            expect(result).not.toContain('class="ai-tag"');
        });

        it('should NOT recognize hashes in middle of words as tags', () => {
            const result = safeParse('file#utils and foo#bar');
            expect(result).not.toContain('class="ai-tag"');
        });

        it('should never turn a link title into markup', () => {
            // Badges are added after sanitizing. Finding text by splitting the HTML on
            // `<[^>]*>` broke on a `>` inside an attribute: the badge closed the title and
            // the rest of it came out as live elements.
            const result = safeParse('[x](https://a "q> #foo <img src=x onerror=x()> <b>INJ</b>")');
            const doc = new DOMParser().parseFromString(result, 'text/html');
            expect(doc.querySelector('img')).toBeNull();
            expect(doc.querySelector('b')).toBeNull();
            expect(doc.querySelector('a')?.getAttribute('title')).toContain('#foo');
        });

        it('should still badge a tag inside link text', () => {
            const result = safeParse('[see #docs](https://example.com)');
            const doc = new DOMParser().parseFromString(result, 'text/html');
            expect(doc.querySelector('a .ai-tag')?.textContent).toBe('docs');
        });
    });
});
