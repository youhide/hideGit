#!/usr/bin/env python3
"""Builds the website's documentation from the Markdown in the repository.

The Markdown stays the one source: README's sections about installing and the documents
in docs/ become pages under docs/ on the website, with links between them
kept on the site and every other link sent to the file on GitHub.

Usage: scripts/build-docs.py <output directory>
Needs the `markdown` package (pip install markdown).
"""

import html
import posixpath
import re
import sys
from pathlib import Path

import markdown

ROOT = Path(__file__).resolve().parent.parent
GITHUB = "https://github.com/youhide/hideGit"
SPONSOR = "https://github.com/sponsors/youhide"

# (page, title, what it is about, source file)
PAGES = [
    ("index", "Getting started", "What hideGit needs, how to install it and how to build it.", "README.md"),
    ("architecture", "Architecture", "How the code is split and how data flows through it.", "docs/ARCHITECTURE.md"),
    ("commit-graph", "Commit graph", "How the lanes are laid out, and how fast.", "docs/COMMIT_GRAPH.md"),
    ("roadmap", "Roadmap", "Where hideGit is going, milestone by milestone.", "docs/ROADMAP.md"),
]
PAGE_OF = {source: page for page, _, _, source in PAGES}

LINK = re.compile(r"(!?\[[^\]]*\])\(([^)\s]+)\)")


def getting_started() -> str:
    """README from "Requirements" to "Built with", as a page of its own."""
    text = (ROOT / "README.md").read_text()
    return "# Getting started\n\n" + text[text.index("## Requirements") : text.index("## Built with")]


def rewrite_links(text: str, source: str) -> str:
    """Keeps links between pages on the site; sends the rest to GitHub."""
    base = posixpath.dirname(source)

    def fix(match: re.Match) -> str:
        label, target = match.groups()
        if re.match(r"^[a-z]+:|^#|^//", target):
            return match.group(0)
        path, _, anchor = target.partition("#")
        resolved = posixpath.normpath(posixpath.join(base, path)) if path else source
        anchor = f"#{anchor}" if anchor else ""
        # Only README's sections about installing are on the site.
        if resolved == "README.md" and anchor[1:] not in ("requirements", "installing", "building-from-source", "installing-locally"):
            return f"{label}({GITHUB}/blob/main/README.md{anchor})"
        if resolved in PAGE_OF:
            return f"{label}({PAGE_OF[resolved]}.html{anchor})"
        if resolved.startswith("docs/screenshots/"):
            return f"{label}(../assets/screenshots/{posixpath.basename(resolved)})"
        return f"{label}({GITHUB}/blob/main/{resolved}{anchor})"

    return LINK.sub(fix, text)


def github_slug(text: str, separator: str) -> str:
    """The id GitHub gives a heading, so links written for it work here too."""
    return re.sub(r"[^\w\- ]", "", text.strip().lower()).replace(" ", separator)


def sidebar(current: str, toc: list) -> str:
    items = []
    for page, title, _, _ in PAGES:
        active = page == current
        current_mark = ' aria-current="page"' if active else ""
        entry = f'<a href="{page}.html"{current_mark}>{html.escape(title)}</a>'
        if active and toc:
            sections = "".join(
                f'<li><a href="#{t["id"]}">{t["name"]}</a></li>' for t in toc
            )
            entry += f'<ul class="toc">{sections}</ul>'
        items.append(f"<li>{entry}</li>")
    return "<ul>" + "".join(items) + "</ul>"


def neighbours(index: int) -> str:
    links = []
    if index > 0:
        page, title, _, _ = PAGES[index - 1]
        links.append(f'<a class="prev" href="{page}.html"><span>Previous</span>{html.escape(title)}</a>')
    if index + 1 < len(PAGES):
        page, title, _, _ = PAGES[index + 1]
        links.append(f'<a class="next" href="{page}.html"><span>Next</span>{html.escape(title)}</a>')
    return f'<nav class="pager">{"".join(links)}</nav>'


TEMPLATE = """<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>{title} · hideGit docs</title>
  <meta name="description" content="{about}">
  <meta name="theme-color" content="#16171f">
  <link rel="icon" href="../favicon-32.png" type="image/png" sizes="32x32">
  <link rel="icon" href="../favicon.svg" type="image/svg+xml" sizes="any">
  <link rel="apple-touch-icon" href="../favicon-180.png">
  <link rel="preconnect" href="https://fonts.googleapis.com">
  <link rel="preconnect" href="https://fonts.gstatic.com" crossorigin>
  <link href="https://fonts.googleapis.com/css2?family=Inter:wght@400;500;600;700;800&family=JetBrains+Mono:wght@400;600&display=swap" rel="stylesheet">
  <link rel="stylesheet" href="../style.css">
  <link rel="stylesheet" href="../docs.css">
</head>
<body class="docs">
  <div class="aurora" aria-hidden="true"><span></span><span></span><span></span></div>

  <header class="nav">
    <a class="brand" href="../"><img src="../icon.svg" alt="" width="30" height="30">hideGit</a>
    <nav>
      <a href="../#features">Features</a>
      <a href="../#download">Download</a>
      <a href="index.html" aria-current="page">Docs</a>
      <a href="{sponsor}">Sponsor</a>
    </nav>
    <a class="gh" href="{github}">
      <svg viewBox="0 0 16 16" width="18" height="18" aria-hidden="true"><path fill="currentColor" d="M8 0C3.58 0 0 3.58 0 8c0 3.54 2.29 6.53 5.47 7.59.4.07.55-.17.55-.38 0-.19-.01-.82-.01-1.49-2.01.37-2.53-.49-2.69-.94-.09-.23-.48-.94-.82-1.13-.28-.15-.68-.52-.01-.53.63-.01 1.08.58 1.23.82.72 1.21 1.87.87 2.33.66.07-.52.28-.87.51-1.07-1.78-.2-3.64-.89-3.64-3.95 0-.87.31-1.59.82-2.15-.08-.2-.36-1.02.08-2.12 0 0 .67-.21 2.2.82.64-.18 1.32-.27 2-.27.68 0 1.36.09 2 .27 1.53-1.04 2.2-.82 2.2-.82.44 1.1.16 1.92.08 2.12.51.56.82 1.27.82 2.15 0 3.07-1.87 3.75-3.65 3.95.29.25.54.73.54 1.48 0 1.07-.01 1.93-.01 2.2 0 .21.15.46.55.38A8.013 8.013 0 0016 8c0-4.42-3.58-8-8-8z"/></svg>
      <span>GitHub</span>
    </a>
  </header>

  <div class="docs-layout">
    <aside class="docs-side">
      <details open>
        <summary>Documentation</summary>
        {sidebar}
      </details>
    </aside>
    <main class="docs-body">
      <article class="prose">
{content}
      </article>
      {pager}
      <p class="edit"><a href="{github}/blob/main/{source}">Edit this page on GitHub</a></p>
    </main>
  </div>

  <footer>
    <div class="brand"><img src="../icon.svg" alt="" width="24" height="24">hideGit</div>
    <p>Made with Rust by <a href="https://github.com/youhide">youhide</a>. GPL-3.0.</p>
    <nav>
      <a href="{github}">GitHub</a>
      <a href="{sponsor}">Sponsor</a>
      <a href="{github}/issues">Issues</a>
    </nav>
  </footer>

  <script src="../docs.js" defer></script>
</body>
</html>
"""


def build(out: Path) -> None:
    out.mkdir(parents=True, exist_ok=True)
    for index, (page, title, about, source) in enumerate(PAGES):
        text = getting_started() if source == "README.md" else (ROOT / source).read_text()
        text = rewrite_links(text, source)
        md = markdown.Markdown(
            extensions=["extra", "sane_lists", "toc"],
            extension_configs={
                "toc": {
                    "permalink": "#",
                    "permalink_class": "anchor",
                    "toc_depth": "2",
                    "slugify": github_slug,
                },
            },
        )
        content = md.convert(text)
        # Task lists, as GitHub shows them.
        content = re.sub(r"<li>(<p>)?\[x\] ", r'<li class="task done">\1', content)
        content = re.sub(r"<li>(<p>)?\[ \] ", r'<li class="task">\1', content)
        toc = md.toc_tokens[0]["children"] if md.toc_tokens else []
        page_html = TEMPLATE.format(
            title=html.escape(title),
            about=html.escape(about),
            github=GITHUB,
            sponsor=SPONSOR,
            sidebar=sidebar(page, toc),
            content=content,
            pager=neighbours(index),
            source=source,
        )
        (out / f"{page}.html").write_text(page_html)
        print(f"docs/{page}.html  from {source}")


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    build(Path(sys.argv[1]))
