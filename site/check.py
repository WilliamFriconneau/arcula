#!/usr/bin/env python3
"""Vérifie le site statique : liens internes, titres, aucune ressource externe.
Usage : python3 site/check.py   (bibliothèque standard seulement)"""
import sys
from html.parser import HTMLParser
from pathlib import Path

ROOT = Path(__file__).resolve().parent
PAGES = [ROOT / "index.html", ROOT / "robustus" / "index.html"]


class P(HTMLParser):
    def __init__(self):
        super().__init__()
        self.h1 = 0
        self.links = []   # (attr, value)
        self.ids = set()
        self.scripts = 0
        self.imgs_without_alt = 0
        self.imgs_without_size = 0
        self.lang = None
        self.title = False
        self.has_title = False

    def handle_starttag(self, tag, attrs):
        a = dict(attrs)
        if tag == "html":
            self.lang = a.get("lang")
        if tag == "h1":
            self.h1 += 1
        if tag == "script":
            self.scripts += 1
        if tag == "title":
            self.has_title = True
        if tag == "img":
            if not a.get("alt", "").strip():
                self.imgs_without_alt += 1
            if not (a.get("width") and a.get("height")):
                self.imgs_without_size += 1
        if "id" in a:
            self.ids.add(a["id"])
        for k in ("href", "src"):
            if k in a:
                self.links.append((k, a[k], tag, a))


errors = []
for page in PAGES:
    p = P()
    p.feed(page.read_text(encoding="utf-8"))
    name = page.relative_to(ROOT)
    if p.h1 != 1:
        errors.append(f"{name}: {p.h1} h1 (1 attendu)")
    if p.lang != "fr":
        errors.append(f"{name}: lang != fr")
    if not p.has_title:
        errors.append(f"{name}: pas de <title>")
    if p.scripts:
        errors.append(f"{name}: script interdit (site sans JS)")
    if p.imgs_without_alt:
        errors.append(f"{name}: img sans alt")
    if p.imgs_without_size:
        errors.append(f"{name}: img sans width/height")
    for attr, val, tag, a in p.links:
        if val.startswith(("http://", "https://", "//")) and tag != "a":
            errors.append(f"{name}: ressource externe {val}")
        elif val == "#":
            if "data-a-brancher" not in a:
                errors.append(f"{name}: lien '#' sans data-a-brancher")
        elif val.startswith("#"):
            if val[1:] not in p.ids:
                errors.append(f"{name}: ancre {val} introuvable")
        elif not val.startswith(("http://", "https://", "mailto:")):  # lien ou image locale
            target = (page.parent / val.split("#")[0]).resolve()
            if target.is_dir():
                target = target / "index.html"
            if not target.exists():
                errors.append(f"{name}: lien cassé {val}")

if errors:
    print("\n".join(errors))
    sys.exit(1)
print(f"OK : {len(PAGES)} pages, liens internes valides, aucune ressource externe")
