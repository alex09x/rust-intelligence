/*
 * rust-intelligence — renders docs/ARCHITECTURE.md into site/docs.html at deploy, so the text is in the HTML
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 *
 * Usage: NODE_PATH=<dir with marked@12.0.2> node tools/site/render_docs.cjs <ARCHITECTURE.md> <docs.html>
 * The same transforms as site/docs.js, which still renders the page when it is opened without this step.
 */
"use strict";
const fs = require("fs");
const { marked } = require("marked");

const REPO_DOCS = "https://github.com/alex09x/rust-intelligence/blob/main/docs/";
const SITE_ASSETS = "../site/assets/";

const [mdPath, htmlPath] = process.argv.slice(2);
const md = fs.readFileSync(mdPath, "utf8");
const page = fs.readFileSync(htmlPath, "utf8");

const text = (html) =>
  html.replace(/<[^>]+>/g, "").replace(/&amp;/g, "&").replace(/&lt;/g, "<").replace(/&gt;/g, ">")
    .replace(/&quot;/g, '"').replace(/&#39;/g, "'");
const slug = (s) => s.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-|-$/g, "");

let body = marked.parse(md, { gfm: true });
body = body.replace(/<img([^>]*?) src="([^"]*)"/g, (_, pre, src) =>
  `<img${pre} src="${src.startsWith(SITE_ASSETS) ? "assets/" + src.slice(SITE_ASSETS.length) : src}" loading="lazy"`);
body = body.replace(/<a href="([^"]*)"/g, (all, href) =>
  /^(https?:|mailto:|#)/.test(href) ? all : `<a href="${new URL(href, REPO_DOCS).href}"`);
body = body.replace(/<table>/g, '<div class="tbl"><table>').replace(/<\/table>/g, "</table></div>");
const toc = [];
body = body.replace(/<h([23])>([\s\S]*?)<\/h\1>/g, (_, level, inner) => {
  const id = slug(text(inner));
  toc.push(`<a href="#${id}"${level === "3" ? ' class="sub"' : ""}>${inner.replace(/<[^>]+>/g, "")}</a>`);
  return `<h${level} id="${id}">${inner}</h${level}>`;
});

const article = /<article class="doc" id="top">[\s\S]*?<\/article>/;
const tocNav = '<nav id="toc"></nav>';
if (!article.test(page) || !page.includes(tocNav)) throw new Error("docs.html has no article or toc to fill");
const out = page
  .replace(article, () => `<article class="doc" id="top" data-rendered="1">\n${body}</article>`)
  .replace(tocNav, () => `<nav id="toc">${toc.join("")}</nav>`);
fs.writeFileSync(htmlPath, out);
console.log(`docs.html: ${body.length} bytes of article, ${toc.length} headings`);
