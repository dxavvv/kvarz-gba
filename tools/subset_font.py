#!/usr/bin/env python3
"""Builds the small CJK fallback fonts used for the Chinese, Japanese and Korean interfaces.

Usage:
    pip install fonttools
    python tools/subset_font.py sc=NotoSansSC-Regular.otf jp=NotoSansJP-Regular.otf kr=NotoSansKR-Regular.otf

Takes the Noto Sans fonts (SIL OFL 1.1, https://github.com/notofonts/noto-cjk, the "SubsetOTF"
regional builds are enough) and keeps only the characters that occur in the matching column of
crates/kvarz-desktop/lang/strings.tsv (zh / ja / ko) plus the native language names shown in the
language picker. You can pass any subset of the three fonts; run it again after changing the
translations. Results go to crates/kvarz-desktop/assets/NotoSans<SC|JP|KR>-subset.otf.

The fonts are loaded in the order SC, JP, KR, so the JP font only keeps characters the SC one
does not already cover, and the KR font only the ones neither of the others has.
"""
import sys
from pathlib import Path

from fontTools import subset

ROOT = Path(__file__).resolve().parent.parent
TSV = ROOT / "crates/kvarz-desktop/lang/strings.tsv"
ASSETS = ROOT / "crates/kvarz-desktop/assets"
# (key, TSV column name, native language name shown in the picker – see i18n.rs)
FONTS = [("sc", "zh", "中文"), ("jp", "ja", "日本語"), ("kr", "ko", "한국어")]


def column_chars(column: str) -> set[str]:
    lines = [l for l in TSV.read_text(encoding="utf-8").splitlines() if l and not l.startswith("#")]
    header = lines[0].split("\t")
    idx = header.index(column)
    chars: set[str] = set()
    for line in lines[1:]:
        cells = line.split("\t")
        if len(cells) > idx:
            chars.update(cells[idx])
    return chars


def build(src: Path, chars: set[str], out: Path) -> None:
    options = subset.Options()
    options.layout_features = ["*"]
    options.notdef_outline = True
    options.name_IDs = ["*"]
    options.hinting = False
    font = subset.load_font(str(src), options)
    subsetter = subset.Subsetter(options)
    subsetter.populate(text="".join(sorted(chars)))
    subsetter.subset(font)
    out.parent.mkdir(parents=True, exist_ok=True)
    subset.save_font(font, str(out), options)
    print(f"{len(chars)} characters -> {out} ({out.stat().st_size} bytes)")


def main() -> None:
    given = dict(a.split("=", 1) for a in sys.argv[1:] if "=" in a)
    if not given:
        sys.exit(__doc__)
    covered: set[str] = set()
    for key, column, native in FONTS:
        chars = column_chars(column) | set(native)
        # ASCII is covered by the built-in fonts, earlier CJK fonts win for shared characters.
        wanted = {c for c in chars if ord(c) > 0x7F} - covered
        covered |= wanted
        if key in given:
            build(Path(given[key]), wanted, ASSETS / f"NotoSans{key.upper()}-subset.otf")


if __name__ == "__main__":
    main()
