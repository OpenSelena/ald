#!/usr/bin/env python3
"""Generate the pinned gallery-dl extractor parity fixture.

The fixture is derived from a gallery-dl source checkout and contains:
- public URL routing cases from test/results/*.py
- expected Python extractor category/subcategory/class metadata
- expected ALD category mapping used by the routing harness
- extractor configuration option names discovered in extractor sources

The generated file contains no cookies, tokens, credentials, or personal data.
"""

from __future__ import annotations

import argparse
import ast
import json
import re
import sys
from pathlib import Path

SUITE_ALD_CATEGORY = {
    "4plebs": "foolfuuka",
    "8kun": "vichan",
    "94chan": "jschan",
    "acidimg": "imagehost",
    "aibooru": "danbooru",
    "allgirlbooru": "gelbooru_v01",
    "animereactor": "joyreactor",
    "archivedmoe": "foolfuuka",
    "archiveofsins": "foolfuuka",
    "atfbooru": "danbooru",
    "atfforum": "xenforo",
    "azurlanewiki": "wikimedia",
    "b4k": "foolfuuka",
    "baraag": "mastodon",
    "bbw-chan": "lynxchan",
    "bcbnsfw": "szurubooru",
    "bitly": "urlshortener",
    "blacktowhite": "xenforo",
    "blogspot": "blogger",
    "booruvar": "danbooru",
    "bulbapedia": "wikimedia",
    "cavemanon": "shimmie2",
    "celebforum": "xenforo",
    "chelseacrew": "shopify",
    "coomer": "kemono",
    "derpibooru": "philomena",
    "desuarchive": "foolfuuka",
    "drawfriends": "gelbooru_v01",
    "e6ai": "e621",
    "e926": "e621",
    "endchan": "lynxchan",
    "fandom": "wikimedia",
    "fappic": "imagehost",
    "fashionnova": "shopify",
    "fireden": "foolfuuka",
    "furbooru": "philomena",
    "gurochan": "vichan",
    "hentaienvy": "imhentai",
    "hentaiera": "imhentai",
    "hentaifox": "imhentai",
    "hentairox": "imhentai",
    "hentaizap": "imhentai",
    "horne": "nijie",
    "hypnohub": "safebooru",
    "idolcomplex": "sankaku",
    "illusioncardsbooru": "gelbooru_v01",
    "imagetwist": "imagehost",
    "imagevenue": "imagehost",
    "imgadult": "imagehost",
    "imgclick": "imagehost",
    "imgdrive": "imagehost",
    "imglike": "chevereto",
    "imgpv": "imagehost",
    "imgspice": "imagehost",
    "imgtaxi": "imagehost",
    "imgwallet": "imagehost",
    "imxto": "imagehost",
    "jpgfish": "chevereto",
    "kohlchan": "lynxchan",
    "konachan": "moebooru",
    "lesbianenergy": "misskey",
    "lightbrd": "nitter",
    "lolibooru": "moebooru",
    "loungeunderwear": "shopify",
    "mangakakalot": "manganelo",
    "manganato": "manganelo",
    "mariowiki": "wikimedia",
    "mastodonsocial": "mastodon",
    "mediawiki": "wikimedia",
    "mgewiki": "wikimedia",
    "michaelscameras": "shopify",
    "misskeyart": "misskey",
    "misskeydesign": "misskey",
    "misskeyio": "misskey",
    "modcloth": "shopify",
    "natomanga": "manganelo",
    "naverblog": "naver-blog",
    "naverchzzk": "naver-chzzk",
    "naverwebtoon": "naver-webtoon",
    "nelomanga": "manganelo",
    "nitternet": "nitter",
    "nitterspace": "nitter",
    "nittertiekoetter": "nitter",
    "nozrip": "shimmie2",
    "nudostarforum": "xenforo",
    "ohpolly": "shopify",
    "omgmiamiswimwear": "shopify",
    "palanq": "foolfuuka",
    "pawoo": "mastodon",
    "picstate": "imagehost",
    "pidgiwiki": "wikimedia",
    "pinupgirlclothing": "shopify",
    "pixhost": "imagehost",
    "pixivnovel": "pixiv-novel",
    "ponybooru": "philomena",
    "pornreactor": "joyreactor",
    "postimg": "imagehost",
    "putmega": "chevereto",
    "raddle": "postmill",
    "raidlondon": "shopify",
    "rbt": "foolfuuka",
    "reactor": "joyreactor",
    "rule34": "safebooru",
    "rule34hentai": "shimmie2",
    "rule34world": "rule34xyz",
    "sakugabooru": "moebooru",
    "schan": "2chen",
    "silverpic": "imagehost",
    "simpcity": "xenforo",
    "smugloli": "vichan",
    "snootbooru": "szurubooru",
    "socialmediagirlsforum": "xenforo",
    "soybooru": "shimmie2",
    "sturdychan": "2chen",
    "sushiski": "misskey",
    "tbib": "safebooru",
    "tco": "urlshortener",
    "thebarchive": "foolfuuka",
    "thecollection": "gelbooru_v01",
    "thecollectionS": "shimmie2",
    "titsintops": "xenforo",
    "turboimagehost": "imagehost",
    "unique-vintage": "shopify",
    "vidyapics": "shimmie2",
    "vidyart2": "gelbooru_v01",
    "vipr": "imagehost",
    "visuabusters": "szurubooru",
    "wikibooks": "wikimedia",
    "wikidata": "wikimedia",
    "wikifeetx": "wikifeet",
    "wikigg": "wikimedia",
    "wikimediacommons": "wikimedia",
    "wikinews": "wikimedia",
    "wikipedia": "wikimedia",
    "wikiquote": "wikimedia",
    "wikisource": "wikimedia",
    "wikispecies": "wikimedia",
    "wikiversity": "wikimedia",
    "wikivoyage": "wikimedia",
    "wiktionary": "wikimedia",
    "windsorstore": "shopify",
    "xbooru": "safebooru",
    "xcancel": "nitter",
    "yandere": "moebooru",
}


def read_version(root: Path) -> str:
    version_file = root / "gallery_dl" / "version.py"
    text = version_file.read_text(encoding="utf-8")
    match = re.search(r'^__version__\s*=\s*["\']([^"\']+)["\']', text, re.M)
    if not match:
        raise SystemExit(f"could not read __version__ from {version_file}")
    return match.group(1)


def try_literal(node: ast.AST):
    try:
        return ast.literal_eval(node)
    except (ValueError, SyntaxError):
        return None


def parse_result_cases(root: Path) -> list[dict]:
    cases = []
    results_dir = root / "test" / "results"
    for path in sorted(results_dir.glob("*.py")):
        if path.name == "__init__.py":
            continue
        source = path.read_text(encoding="utf-8")
        tree = ast.parse(source, filename=str(path))
        suite = path.stem
        for node in ast.walk(tree):
            if not isinstance(node, ast.Dict):
                continue
            fields = {}
            for key_node, value_node in zip(node.keys, node.values):
                if not (isinstance(key_node, ast.Constant) and isinstance(key_node.value, str)):
                    continue
                key = key_node.value
                if key in ("#url", "#category", "#class"):
                    if key == "#class":
                        fields[key] = ast.unparse(value_node)
                    else:
                        fields[key] = try_literal(value_node)
            url = fields.get("#url")
            if not isinstance(url, str):
                continue
            raw_category = fields.get("#category")
            if isinstance(raw_category, tuple) and len(raw_category) == 3:
                category_info = {
                    "base": raw_category[0],
                    "category": raw_category[1],
                    "subcategory": raw_category[2],
                }
            else:
                category_info = None
            cases.append(
                {
                    "suite": suite,
                    "url": url,
                    "python_class": fields.get("#class"),
                    "python_category": category_info,
                    "expected_ald_category": SUITE_ALD_CATEGORY.get(suite, suite),
                    "source": f"test/results/{path.name}",
                    "line": node.lineno,
                }
            )
    cases.sort(
        key=lambda item: (
            item["suite"],
            item["url"],
            item["python_class"] or "",
            item["line"],
        )
    )
    return cases


def parse_config_options(root: Path) -> dict[str, list[str]]:
    options: dict[str, list[str]] = {}
    extractor_dir = root / "gallery_dl" / "extractor"
    for path in sorted(extractor_dir.glob("*.py")):
        if path.name in ("__init__.py", "common.py", "message.py"):
            continue
        source = path.read_text(encoding="utf-8")
        tree = ast.parse(source, filename=str(path))
        found: set[str] = set()

        config_aliases = {"config"}
        for node in ast.walk(tree):
            if isinstance(node, ast.Assign):
                if isinstance(node.value, ast.Attribute) and node.value.attr == "config":
                    for target in node.targets:
                        if isinstance(target, ast.Name):
                            config_aliases.add(target.id)
                elif (
                    isinstance(node.value, ast.Name)
                    and node.value.id == "config"
                ):
                    for target in node.targets:
                        if isinstance(target, ast.Name):
                            config_aliases.add(target.id)

        for node in ast.walk(tree):
            if not isinstance(node, ast.Call) or not node.args:
                continue
            func = node.func

            if isinstance(func, ast.Attribute):
                if func.attr in ("config", "oauth_config"):
                    first = node.args[0]
                    if isinstance(first, ast.Constant) and isinstance(first.value, str):
                        found.add(first.value)
                    continue

                if (
                    func.attr == "get"
                    and len(node.args) >= 2
                    and isinstance(node.args[0], ast.Tuple)
                    and node.args[0].elts
                    and isinstance(node.args[0].elts[0], ast.Constant)
                    and node.args[0].elts[0].value == "extractor"
                    and isinstance(node.args[1], ast.Constant)
                    and isinstance(node.args[1].value, str)
                ):
                    found.add(node.args[1].value)
                    continue

            if isinstance(func, ast.Name) and func.id in config_aliases:
                first = node.args[0]
                if isinstance(first, ast.Constant) and isinstance(first.value, str):
                    found.add(first.value)

        if found:
            options[path.stem] = sorted(found)
    return dict(sorted(options.items()))


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--gallery-dl",
        type=Path,
        default=Path(__file__).resolve().parents[2] / "gallery-dl",
        help="path to a gallery-dl source checkout (default: ../gallery-dl)",
    )
    parser.add_argument(
        "--output",
        type=Path,
        default=Path(__file__).resolve().parents[1]
        / "tests"
        / "fixtures"
        / "gallerydl-1.32.22-parity.json",
        help="fixture output path",
    )
    args = parser.parse_args()

    root = args.gallery_dl.resolve()
    version = read_version(root)
    if version != "1.32.22":
        raise SystemExit(
            f"expected gallery-dl 1.32.22 baseline, found {version} at {root}"
        )

    fixture = {
        "schema_version": 1,
        "gallery_dl_version": version,
        "provenance": {
            "source": "gallery-dl source checkout",
            "generator": "scripts/generate_gallerydl_parity_fixture.py",
            "routing_cases": "test/results/*.py",
            "config_options": "gallery_dl/extractor/*.py",
        },
        "routing_cases": parse_result_cases(root),
        "config_options": parse_config_options(root),
    }

    output = args.output
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_text(
        json.dumps(fixture, ensure_ascii=False, indent=2, sort_keys=True) + "\n",
        encoding="utf-8",
    )
    print(
        f"wrote {output}: {len(fixture['routing_cases'])} routing cases, "
        f"{len(fixture['config_options'])} config-option modules "
        f"(gallery-dl {version})"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
