"""Render the static release blog from a paginated GitHub release export on stdin."""

import json
import re
import sys
from dataclasses import dataclass
from datetime import datetime
from html import escape
from pathlib import Path
from textwrap import shorten
from xml.etree import ElementTree as ET

from markdown_it import MarkdownIt

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
BLOG = ROOT / "docs/blog"
SITE = "https://techdev009.github.io/fast-code-graph/"
PUBLIC = SITE + "blog/"
REPO = "https://github.com/TechDev009/fast-code-graph"
VERSION = r"[0-9]+\.[0-9]+\.[0-9]+(?:-[a-zA-Z0-9.-]+)?"
MD = MarkdownIt("commonmark", {"html": False}).disable("image").enable("table")


@dataclass(frozen=True)
class Post:
    tag: str
    published: str
    title: str
    summary: str
    article: str
    notes: str
    prerelease: bool

    @property
    def path(self):
        return self.tag + ".html"

    @property
    def meta(self):
        when = datetime.fromisoformat(self.published)
        label = "Pre-release" if self.prerelease else ""
        return (f'<div class="meta"><b>{self.tag}</b> {label}'
                f'<time datetime="{when.date()}">{when:%B} {when.day}, {when.year}</time></div>')


def sections(path):
    text = path.read_text(encoding="utf-8")
    headings = list(re.finditer(r"^## \[([^\]]+)\][ \t]*(.*)$", text, re.M))
    entries = {}
    for i, heading in enumerate(headings):
        version, label = heading.groups()
        if not re.fullmatch(VERSION, version):
            continue
        end = headings[i + 1].start() if i + 1 < len(headings) else len(text)
        entries["v" + version] = (label, text[heading.end():end].strip())
    return entries


def excerpt(text):
    for token in MD.parse(text):
        if token.type == "inline" and token.level > 0:
            content = "".join(" " if t.type == "softbreak" else t.content
                              for t in token.children if t.type in {"text", "code_inline", "softbreak"})
            if len(content) > 24:
                return shorten(content, width=180, placeholder="...")
    return ""


def posts(pages):
    changes = sections(ROOT / "CHANGELOG.md")
    stories = sections(HERE / "stories.md")
    for releases in pages:
        for release in releases:
            tag = release["tag_name"]
            if release["draft"] or not release["published_at"] or not re.fullmatch("v" + VERSION, tag):
                continue
            notes = changes.get(tag, ("", ""))[1] or release["body"] or ""
            title, story = stories.get(tag, ("", ""))
            if not title:
                name = release["name"]
                title = name if name and name != tag else f"What's new in FCG {tag}"
            lead, _, article = story.partition("\n\n")
            summary = lead or excerpt(notes) or f"Download FCG {tag} and view the release on GitHub."
            yield Post(tag, release["published_at"], title, summary, MD.render(article),
                       MD.render(notes), release["prerelease"])


def page(path, title, summary, main):
    title = escape(title) + " | Fast Code Graph"
    return f"""<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>{title}</title>
  <meta name="description" content="{escape(summary)}">
  <meta name="theme-color" content="#09090a">
  <link rel="canonical" href="{PUBLIC}{path}">
  <meta property="og:title" content="{title}">
  <meta property="og:description" content="{escape(summary)}">
  <meta property="og:type" content="{'website' if path == 'index.html' else 'article'}">
  <meta property="og:image" content="{SITE}assets/graph-flow.webp">
  <link rel="alternate" type="application/atom+xml" title="Fast Code Graph releases" href="feed.xml">
  <link rel="icon" href="../assets/mark.svg">
  <link rel="stylesheet" href="../site.css">
  <link rel="stylesheet" href="../blog.css">
</head>
<body>
  <a class="skip" href="#main">Skip to content</a>
  <header class="mast">
    <div class="wrap row">
      <a class="brand" href="../index.html"><img src="../assets/mark.svg" alt="" width="35" height="26">Fast Code Graph</a>
      <a class="install" href="../index.html#install">Install FCG <span aria-hidden="true">→</span></a>
    </div>
  </header>
  <main class="wrap" id="main">
    {main}
  </main>
  <footer><div class="wrap row">
    <a class="brand" href="../index.html"><img src="../assets/mark.svg" alt="" width="32" height="24">Fast Code Graph</a>
    <a href="index.html">Release blog</a>
    <a href="feed.xml">Atom feed</a>
    <a href="{REPO}">GitHub</a>
  </div></footer>
</body>
</html>
"""


def archive(items):
    latest, *earlier = items
    rows = "\n".join(f"""<li><a class="entry" href="{p.path}">
      {p.meta}
      <div><h3>{escape(p.title)}</h3><p>{escape(p.summary)}</p></div>
      <span aria-hidden="true">→</span>
    </a></li>""" for p in earlier)
    main = f"""<div class="heading row">
      <h1>Release blog<span>.</span></h1>
      <a href="feed.xml">Atom feed <span aria-hidden="true">↗</span></a>
    </div>
    <a class="feature" href="{latest.path}">
      {latest.meta}
      <h2>{escape(latest.title)}</h2>
      <p>{escape(latest.summary)}</p>
      <span class="read">Read latest post <span aria-hidden="true">→</span></span>
    </a>
    <h2 class="kicker">Earlier releases</h2>
    <ol>{rows}</ol>"""
    return page("index.html", "Release blog", "New features, fixes and upgrade notes for each release of Fast Code Graph.", main)


def article(post, newer, older):
    jump = '<a href="#changes">Jump to release notes ↓</a>' if post.article and post.notes else ''
    notes = '<h2 id="changes">Release notes</h2>\n' + post.notes if post.notes else ''
    links = []
    if newer:
        links.append(f'<a href="{newer.path}" rel="next">← Newer <b>{newer.tag}</b></a>')
    if older:
        links.append(f'<a href="{older.path}" rel="prev">Older <b>{older.tag}</b> →</a>')
    main = f"""<a class="back" href="index.html">← All releases</a>
    <article>
      <header>
        {post.meta}
        <h1>{escape(post.title)}</h1>
        <p class="lede">{escape(post.summary)}</p>
      </header>
      <div class="layout">
        <aside>
          {jump}
          <a href="{REPO}/releases/tag/{post.tag}">GitHub release ↗</a>
          <a href="{REPO}/tree/{post.tag}">Source code ↗</a>
        </aside>
        <div class="prose">
{post.article}{notes}
        </div>
      </div>
    </article>
    <nav class="siblings" aria-label="Adjacent releases">{''.join(links)}</nav>"""
    return page(post.path, f"{post.tag} - {post.title}", post.summary, main)


def feed(items):
    root = ET.Element("feed", xmlns="http://www.w3.org/2005/Atom")
    ET.SubElement(root, "id").text = PUBLIC
    ET.SubElement(root, "title").text = "Fast Code Graph releases"
    ET.SubElement(root, "updated").text = items[0].published
    ET.SubElement(root, "link", rel="self", href=PUBLIC + "feed.xml")
    ET.SubElement(root, "link", href=PUBLIC)
    ET.SubElement(ET.SubElement(root, "author"), "name").text = "Fast Code Graph"
    for post in items:
        entry = ET.SubElement(root, "entry")
        ET.SubElement(entry, "title").text = f"{post.tag} - {post.title}"
        ET.SubElement(entry, "id").text = PUBLIC + post.path
        ET.SubElement(entry, "link", href=PUBLIC + post.path)
        ET.SubElement(entry, "updated").text = post.published
        ET.SubElement(entry, "summary").text = post.summary
    ET.indent(root)
    return ET.tostring(root, encoding="unicode") + "\n"


def main():
    items = sorted(posts(json.load(sys.stdin)), key=lambda post: post.published, reverse=True)
    if not items:
        raise SystemExit("No published FCG releases found")
    latest = next((p for p in items if not p.prerelease), items[0])
    home = BLOG.parent / "index.html"
    updated, matches = re.subn(
        r'<a class="release" href="blog/[^"]+"><span>[^<]+</span>',
        f'<a class="release" href="blog/{latest.path}"><span>{latest.tag}</span>',
        home.read_text(encoding="utf-8"),
    )
    if matches != 1:
        raise SystemExit("Expected one release link on the homepage")
    BLOG.mkdir(exist_ok=True)
    for i, post in enumerate(items):
        newer = items[i - 1] if i else None
        older = items[i + 1] if i + 1 < len(items) else None
        (BLOG / post.path).write_text(article(post, newer, older), encoding="utf-8")
    (BLOG / "index.html").write_text(archive(items), encoding="utf-8")
    (BLOG / "feed.xml").write_text(feed(items), encoding="utf-8")
    home.write_text(updated, encoding="utf-8")
    print(f"Rendered {len(items)} release posts. Homepage links to {latest.tag}.")


if __name__ == "__main__":
    main()
