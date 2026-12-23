// SPDX-License-Identifier: AGPL-3.0-only

// Copyright (C) 2026 Nico Wiedemann
//
// This file is part of Stashpad.
// Stashpad is free software: you can redistribute it and/or modify
// it under the terms of the GNU Affero General Public License, version 3,
// as published by the Free Software Foundation.
// This program is distributed in the hope that it will be useful,
// but WITHOUT ANY WARRANTY; without even the implied warranty of
// MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.
// See the GNU Affero General Public License for more details.
import { Marked } from "marked";
import { markedHighlight } from "marked-highlight";
import hljs from "highlight.js";
import DOMPurify from "dompurify";
import type { RefState } from "./stash-refs";
import { readFileRef, type FileRefResolver } from "./file-refs";
import { findInText, firstInText, isHexColor, tagAtStart } from "./tags";
import { log } from "./log";

/**
 * How a `stash:` link should look, supplied by the component rendering it.
 *
 * `label` is the target's live first line; without it the label stored in the link
 * is shown. `note` is a short, already translated suffix such as "moved to Work".
 */
export interface RefDisplay {
    state: RefState | "unknown";
    label?: string;
    note?: string;
}

export type RefResolver = (id: string) => RefDisplay;

// Set only for the duration of one synchronous `safeParse` call. marked renders
// synchronously, so no other parse can observe it.
let activeRefResolver: RefResolver | null = null;
// The same, for `@path` references to files in the context's linked project folder.
let activeFileResolver: FileRefResolver | null = null;

const STASH_HREF = /^stash:([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12})$/;

export function escapeHtml(text: string): string {
    return text
        .replace(/&/g, "&amp;")
        .replace(/</g, "&lt;")
        .replace(/>/g, "&gt;")
        .replace(/"/g, "&quot;");
}

const ALLOWED_TAGS = [
    // Markdown block elements
    'p', 'br', 'h1', 'h2', 'h3', 'h4', 'h5', 'h6',
    'blockquote', 'pre', 'code', 'hr',
    // Lists
    'ul', 'ol', 'li',
    // Inline formatting
    'strong', 'em', 'del', 's', 'sub', 'sup', 'mark',
    // Links & images
    'a', 'img',
    // Tables
    'table', 'thead', 'tbody', 'tr', 'th', 'td',
    // Custom extension elements (tags, mentions, commands)
    'span',
    // Definition lists
    'dl', 'dt', 'dd',
    // Details/summary
    'details', 'summary',
];
const allowedTags = new Set(ALLOWED_TAGS);

/** A whole comment, a whole tag with its name, or a lone `<`. */
const HTML_PIECE = /<!--[\s\S]*?-->|<\/?([a-zA-Z][a-zA-Z0-9-]*)(?:"[^"]*"|'[^']*'|[^"'<>])*>|</g;

/**
 * Turn every tag this app does not render into the text it was typed as.
 *
 * The sanitizer would take it out without a trace, and prompts are full of tags of their
 * own: `<instructions>` was missing on the card and was there when the stash was copied.
 * One that never closes, such as `<title>` or `<script>`, took everything after it along.
 */
function escapeOtherTags(html: string): string {
    return html.replace(HTML_PIECE, (piece, name?: string) =>
        piece.startsWith('<!--') || (name && allowedTags.has(name.toLowerCase()))
            ? piece
            : escapeHtml(piece),
    );
}

/** Whether marked would start an HTML block here with a tag that is only text to us. */
const OTHER_TAG_AT_START = /^ {0,3}<\/?([a-zA-Z][a-zA-Z0-9-]*)/;

// Initialize marked with syntax highlighting
// Using a singleton ensures we don't accidentally stack extensions if we used marked.use() repeatedly in components
const markedInstance = new Marked(
    markedHighlight({
        langPrefix: 'hljs language-',
        highlight(code, lang) {
            const language = hljs.getLanguage(lang) ? lang : 'plaintext';
            return hljs.highlight(code, { language }).value;
        }
    }),
    {
        tokenizer: {
            // Leaves a line that starts with such a tag to the other rules, so what is
            // between `<instructions>` and its end is still rendered as Markdown. Within an
            // HTML block it would all be plain text without its line breaks.
            html(src) {
                const name = OTHER_TAG_AT_START.exec(src)?.[1];
                return name && !allowedTags.has(name.toLowerCase()) ? undefined : false;
            },
        },
        renderer: {
            html(token) {
                return escapeOtherTags(token.text);
            },
            // A `stash:` link becomes a reference chip. It is emitted as a span with the
            // id in `title`, because DOMPurify drops the scheme from `href` and every
            // data attribute; `injectRefs` turns it into the interactive chip after
            // sanitizing. Any other link renders as marked always did.
            link(token) {
                const match = STASH_HREF.exec(token.href ?? "");
                if (!match) return false;
                const id = match[1].toLowerCase();
                const display = activeRefResolver?.(id) ?? { state: "unknown" as const };
                const label = display.label || token.text || id.slice(0, 8);
                const note = display.note
                    ? `<span class="stash-ref-note">${escapeHtml(display.note)}</span>`
                    : "";
                return (
                    `<span class="stash-ref stash-ref-${display.state}" title="stash:${id}">` +
                    `<span class="stash-ref-label">${escapeHtml(label)}</span>${note}</span>`
                );
            },
        },
        extensions: [
            {
                name: 'mention',
                level: 'inline',
                start(src) {
                    const match = src.match(/(?:^|\s)(@\S+)/);
                    if (match && match.index !== undefined) {
                        return match.index + (match[0].match(/^\s/) ? 1 : 0);
                    }
                    return undefined;
                },
                // `@"quoted path"` or a bare `@path`, read the way the editor writes them.
                // Sentence punctuation after a bare path stays outside the mention.
                tokenizer(src) {
                    const ref = readFileRef(src);
                    if (ref) {
                        return {
                            type: 'mention',
                            raw: ref.raw,
                            text: ref.raw,
                            path: ref.path,
                        };
                    }
                },
                // With a linked folder, the mention becomes a file chip the card can show a
                // preview for, marked when the folder does not hold it. Like a stash chip,
                // the path rides in `title` because DOMPurify drops data attributes;
                // `injectFileRefs` moves it after sanitizing. Without a folder, a mention
                // renders as it always has.
                renderer(token) {
                    const display = activeFileResolver?.(token.path as string);
                    if (!display) {
                        return `<span class="ai-mention">${escapeHtml(token.text)}</span>`;
                    }
                    const state = display.state === 'resolved' ? '' : ' file-ref-unresolved';
                    return (
                        `<span class="ai-mention file-ref${state}" title="file:${escapeHtml(token.path as string)}">` +
                        `${escapeHtml(token.text)}</span>`
                    );
                }
            },
            {
                name: 'command',
                level: 'inline',
                start(src) {
                    const match = src.match(/(?:^|\s)(\/\S+)/);
                    if (match && match.index !== undefined) {
                        // Adjust index if matched with leading whitespace
                        return match.index + (match[0].match(/^\s/) ? 1 : 0);
                    }
                    return undefined;
                },
                tokenizer(src, tokens) {
                    const rule = /^\/\S+/;
                    const match = rule.exec(src);
                    if (match) {
                        return {
                            type: 'command',
                            raw: match[0],
                            text: match[0]
                        };
                    }
                },
                renderer(token) {
                    return `<span class="ai-command">${escapeHtml(token.text)}</span>`;
                }
            },
            // Tags and colors in one: with a rule each, the one that finds nothing would search
            // the whole rest of the paragraph again at every hit of the other.
            {
                name: 'tag',
                level: 'inline',
                start(src) {
                    return firstInText(src)?.start;
                },
                tokenizer(src) {
                    const match = tagAtStart(src);
                    if (match) return { type: 'tag', raw: match, text: match };
                },
                // As it was typed; `injectBadges` makes the badge after sanitizing.
                renderer(token) {
                    return token.raw;
                }
            }
        ]
    }
);

/**
 * Lucide Hash icon at 10 px — identical to the icon used in TagBadge.svelte.
 */
const HASH_ICON_SVG =
    `<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10" ` +
    `viewBox="0 0 24 24" fill="none" stroke="currentColor" ` +
    `stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round">` +
    `<line x1="4" x2="20" y1="9" y2="9"/>` +
    `<line x1="4" x2="20" y1="15" y2="15"/>` +
    `<line x1="10" x2="8" y1="3" y2="21"/>` +
    `<line x1="16" x2="14" y1="3" y2="21"/>` +
    `</svg>`;

export function getTagHue(text: string): number {
    let hash = 0;
    for (let i = 0; i < text.length; i++) {
        hash = text.charCodeAt(i) + ((hash << 5) - hash);
    }
    return Math.abs(hash % 360);
}


/**
 * The classes our own renderers and highlight.js write. Text in a stash can come from a
 * website or a model, and with any other class - or a `style` - it could lay itself over the
 * window and pass for a part of the app.
 */
const OWN_CLASS = /^(?:hljs(?:-[\w-]+)?|language-[\w+#.-]+|ai-[\w-]+|(?:file|stash)-ref[\w-]*|[a-z]+_{1,2})$/;

// An instance of its own, as hooks apply to every use of one.
const purifier = DOMPurify(window);
purifier.addHook('uponSanitizeAttribute', (_node, data) => {
    if (data.attrName !== 'class') return;
    data.attrValue = data.attrValue.split(/\s+/).filter((name) => OWN_CLASS.test(name)).join(' ');
    data.keepAttr = data.attrValue !== '';
});

/**
 * Sanitize HTML output using DOMPurify to prevent XSS attacks.
 * Allows safe tags needed for markdown rendering, syntax highlighting,
 * and custom tag/mention/command extensions.
 */
export function sanitizeHtml(html: string): string {
    return purifier.sanitize(html, {
        ALLOWED_TAGS,
        ALLOWED_ATTR: [
            // Link/image attributes
            'href', 'src', 'alt', 'title', 'target', 'rel',
            // Only our own ones, see OWN_CLASS. No `style`: the badges that need one are put in
            // after this.
            'class',
            // Table attributes
            'align', 'valign', 'colspan', 'rowspan',
            // Misc
            'open',
        ],
        // Allow data: URIs for base64 images but not javascript:
        ALLOW_DATA_ATTR: false,
        ALLOWED_URI_REGEXP: /^(?:(?:https?|mailto|tel):|data:image\/)/i,
    });
}

/**
 * The badge markup for one `#tag` or `#hex`. `fullTag` holds only letters,
 * digits, `_` and `-`, so it cannot carry markup of its own; the rest is constant.
 */
function badgeHtml(fullTag: string): string {
    if (isHexColor(fullTag)) {
        return (
            `<span class="ai-color">` +
            `<span class="ai-color-swatch" style="background-color: ${fullTag};"></span>` +
            `<span class="font-mono lowercase opacity-90">${fullTag}</span>` +
            `</span>`
        );
    }

    const label = fullTag.slice(1);
    const h = getTagHue(fullTag);
    const style = [
        `--tag-bg: hsla(${h}, 75%, 45%, 0.1)`,
        `--tag-bg-dark: hsla(${h}, 80%, 70%, 0.1)`,
        `--tag-border: hsla(${h}, 75%, 45%, 0.2)`,
        `--tag-border-dark: hsla(${h}, 80%, 70%, 0.2)`,
        `--tag-text: hsl(${h}, 75%, 45%)`,
        `--tag-text-dark: hsl(${h}, 80%, 70%)`,
    ].join('; ');

    return `<span class="ai-tag" style="${style}">${HASH_ICON_SVG}${label}</span>`;
}

/**
 * Replace #tag and #hex occurrences in sanitized HTML with badges.
 *
 * This runs after DOMPurify on purpose: the badge carries an SVG icon and inline CSS
 * variables that the sanitizer would strip. It used to find text by splitting the
 * serialized HTML on `<[^>]*>`, which assumes `>` never appears inside an attribute - and
 * a link title can hold one. The split then landed mid-attribute, the inserted badge
 * closed it, and whatever followed in the title became live markup. So it now parses the
 * sanitized HTML and touches text nodes only, which by construction never sit inside a tag.
 * Text inside `<pre>` and `<code>` is left alone, as before.
 */
function injectBadges(html: string): string {
    const template = document.createElement('template');
    template.innerHTML = html;

    const walker = document.createTreeWalker(template.content, NodeFilter.SHOW_TEXT);
    const textNodes: Text[] = [];
    for (let node = walker.nextNode(); node; node = walker.nextNode()) {
        if (!(node as Text).parentElement?.closest('pre, code')) {
            textNodes.push(node as Text);
        }
    }

    for (const node of textNodes) {
        const text = node.data;
        const tags = findInText(text);
        if (tags.length === 0) continue;

        const fragment = document.createDocumentFragment();
        let last = 0;
        for (const tag of tags) {
            fragment.append(text.slice(last, tag.start));
            const badge = document.createElement('template');
            badge.innerHTML = badgeHtml(tag.text);
            fragment.append(badge.content);
            last = tag.start + tag.text.length;
        }
        fragment.append(text.slice(last));
        node.replaceWith(fragment);
    }

    return template.innerHTML;
}

/**
 * Give the reference placeholders left by the link renderer their behaviour.
 *
 * Only the exact shape the renderer emits is matched, and the id must be a UUID,
 * so nothing a user typed can smuggle an attribute through. A hand-written span of
 * the same shape just becomes a chip, which is harmless.
 */
function injectRefs(html: string): string {
    return html.replace(
        /<span class="stash-ref stash-ref-(open|completed|other_context|gone|unknown)" title="stash:([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})">/g,
        (_, state: string, id: string) =>
            `<span class="stash-ref stash-ref-${state}" data-ref-id="${id}"` +
            (state === "gone" ? "" : ` role="link" tabindex="0"`) +
            `>`,
    );
}

/**
 * Give the file chips left by the mention renderer their behaviour: the path moves from
 * `title` (so no native tooltip competes with the preview card) to `data-file-path`, and
 * the chip becomes focusable so the preview is reachable from the keyboard.
 *
 * Only spans that carry the renderer's own class are touched, and the path is read back as
 * an attribute value, never spliced into markup.
 */
function injectFileRefs(html: string): string {
    if (!html.includes('title="file:')) return html;
    const template = document.createElement('template');
    template.innerHTML = html;
    for (const chip of template.content.querySelectorAll<HTMLElement>('span.file-ref[title^="file:"]')) {
        const path = chip.getAttribute('title')!.slice('file:'.length);
        chip.removeAttribute('title');
        chip.setAttribute('data-file-path', path);
        chip.setAttribute('tabindex', '0');
    }
    return template.innerHTML;
}

/** A run of marks that could open an emphasis or a strikethrough. */
const OPENING_MARKS = /(?:^|[^\p{L}\p{N}_])_+(?=\S)|\*+(?=\S)|~+(?=\S)/gu;
/** A line that begins a paragraph of its own without an empty one before it. */
const OWN_PARAGRAPH = /^\s*(?:$|(?:[-*+]|\d+[.)]|#{1,6})\s|\|)/;
const FENCE = /^ {0,3}(`{3,}(?=[^`]*$)|~{3,})/;

/**
 * How much work rendering the marks of a text is.
 *
 * For each one that could open something, marked looks through the rest of the paragraph
 * for its counterpart. So it is not their number that counts, nor the length of the text,
 * but one times the other, paragraph by paragraph. A plan with thousands of bold words
 * costs next to nothing. A log of 64 KB with a lone `**` in every line froze the window
 * for minutes - and did so again at every start, as the stash was still there.
 */
function markCost(text: string): number {
    let cost = 0;
    let marks = 0;
    let length = 0;
    let fence = '';
    const endParagraph = () => {
        cost += marks * length;
        marks = length = 0;
    };
    for (const line of text.split('\n')) {
        const found = FENCE.exec(line)?.[1] ?? '';
        if (fence) {
            if (found.startsWith(fence)) fence = '';
            continue;
        }
        if (found || OWN_PARAGRAPH.test(line)) endParagraph();
        if (found) {
            fence = found;
            continue;
        }
        marks += line.match(OPENING_MARKS)?.length ?? 0;
        length += line.length + 1;
    }
    endParagraph();
    return cost;
}

/** Rendering a text of this cost takes about a quarter of a second. */
const MAX_MARK_COST = 5_000_000;

/**
 * Parse markdown content and sanitize the output to prevent XSS.
 * Use this instead of raw `marked.parse()` + `{@html}`.
 *
 * Pipeline:
 *  1. marked  – tokenises markdown, emits placeholders
 *  2. DOMPurify – strips anything unsafe (XSS prevention)
 *  3. injectBadges – expands placeholders into fully-styled badge HTML
 *  4. injectRefs – makes `stash:` reference chips clickable
 *  5. injectFileRefs – makes `@path` file chips hoverable
 *
 * A text that would take too long to render, or cannot be rendered, is shown as it is.
 *
 * `resolveRef` supplies the live label and state of each referenced stash, and
 * `resolveFile` checks `@path`s against the context's linked project folder.
 */
export function safeParse(
    content: string,
    resolveRef?: RefResolver,
    resolveFile?: FileRefResolver,
): string {
    const asItIs = () => `<pre>${escapeHtml(content)}</pre>`;
    if (markCost(content) > MAX_MARK_COST) return asItIs();
    activeRefResolver = resolveRef ?? null;
    activeFileResolver = resolveFile ?? null;
    try {
        const sanitized = sanitizeHtml(markedInstance.parse(content) as string);
        return injectFileRefs(injectRefs(injectBadges(sanitized)));
    } catch (e) {
        // Quotes nested thousands deep, for one. The queue would not come up over it.
        log.warn("Could not render a text as Markdown:", e instanceof Error ? e.name : typeof e);
        return asItIs();
    } finally {
        activeRefResolver = null;
        activeFileResolver = null;
    }
}

