#!/usr/bin/env python3
"""Vérifie le site statique : liens internes, titres, aucune ressource externe.
Usage : python3 site/check.py   (bibliothèque standard seulement)"""
import sys
from html.parser import HTMLParser
from pathlib import Path

ROOT = Path(__file__).resolve().parent
PAGES = [
    ROOT / "index.html",
    ROOT / "robustus" / "index.html",
    ROOT / "mentions-legales" / "index.html",
    ROOT / "404.html",
]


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
        self.title_text = ""
        self.long_alts = 0
        self.og = set()
        self.has_icon = False
        self.has_touch_icon = False
        self.bare_lists = 0

    def handle_data(self, data):
        if self.title:
            self.title_text += data

    def handle_endtag(self, tag):
        if tag == "title":
            self.title = False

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
            self.title = True
        if tag == "meta" and a.get("property", "").startswith("og:"):
            self.og.add(a["property"])
        if tag == "link" and a.get("rel") == "icon":
            self.has_icon = True
        if tag == "link" and a.get("rel") == "apple-touch-icon":
            self.has_touch_icon = True
        if tag in ("ul", "ol") and a.get("class") in ("captures", "examples", "steps") and a.get("role") != "list":
            self.bare_lists += 1
        if tag == "img":
            if not a.get("alt", "").strip():
                self.imgs_without_alt += 1
            if len(a.get("alt", "")) > 160:
                self.long_alts += 1
            if not (a.get("width") and a.get("height")):
                self.imgs_without_size += 1
        if "id" in a:
            self.ids.add(a["id"])
        for k in ("href", "src"):
            if k in a:
                self.links.append((k, a[k], tag, a))
        if tag in ("img", "source") and a.get("srcset"):
            for cand in a["srcset"].split(","):
                url = cand.strip().split(" ")[0]
                if url:
                    self.links.append(("srcset", url, tag, a))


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
    if len(p.title_text.strip()) < 15:
        errors.append(f"{name}: <title> trop court ou non descriptif")
    if not {"og:title", "og:description", "og:type"} <= p.og:
        errors.append(f"{name}: balises og:title/og:description/og:type manquantes")
    if not p.has_icon:
        errors.append(f"{name}: pas de <link rel=icon>")
    if not p.has_touch_icon:
        errors.append(f"{name}: pas de <link rel=apple-touch-icon>")
    if p.long_alts:
        errors.append(f"{name}: alt de plus de 160 caractères")
    if p.bare_lists:
        errors.append(f"{name}: liste sans role=list (captures/exemples/étapes)")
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
            path = val.split("#")[0]
            # « /x » : chemin depuis la racine du site (page 404, servie à n'importe quelle profondeur)
            base = ROOT if path.startswith("/") else page.parent
            target = (base / path.lstrip("/")).resolve() if path.startswith("/") else (base / path).resolve()
            if target.is_dir():
                target = target / "index.html"
            if not target.exists():
                errors.append(f"{name}: lien cassé {val}")

if errors:
    print("\n".join(errors))
    sys.exit(1)
print(f"OK : {len(PAGES)} pages, liens internes valides, aucune ressource externe")
