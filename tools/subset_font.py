#!/usr/bin/env python3
"""Builds the small CJK fallback font used for the Chinese interface.

Usage:
    pip install fonttools
    python tools/subset_font.py NotoSansSC-Regular.otf

Takes the full Noto Sans SC (SIL OFL 1.1, https://github.com/notofonts/noto-cjk) and keeps only
the characters that occur in the `zh` column of crates/kvarz-desktop/lang/strings.tsv plus the
native language names shown in the language picker. Run it again after changing the Chinese
translations. The result goes to crates/kvarz-desktop/assets/NotoSansSC-subset.otf.
"""
import sys
from pathlib import Path

from fontTools import subset

ROOT = Path(__file__).resolve().parent.parent
TSV = ROOT / "crates/kvarz-desktop/lang/strings.tsv"
OUT = ROOT / "crates/kvarz-desktop/assets/NotoSansSC-subset.otf"
# Native language names shown in the picker (see i18n.rs, Lang::native_name).
EXTRA = "中文"


def main() -> None:
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    chars = set(EXTRA)
    for line in TSV.read_text(encoding="utf-8").splitlines():
        if not line or line.startswith("#"):
            continue
        cells = line.split("\t")
        if len(cells) > 1:
            chars.update(cells[1])
    chars = {c for c in chars if ord(c) > 0x7F}  # ASCII is covered by the built-in fonts
    options = subset.Options()
    options.layout_features = ["*"]
    options.notdef_outline = True
    options.name_IDs = ["*"]
    options.hinting = False
    font = subset.load_font(sys.argv[1], options)
    subsetter = subset.Subsetter(options)
    subsetter.populate(text="".join(sorted(chars)))
    subsetter.subset(font)
    OUT.parent.mkdir(parents=True, exist_ok=True)
    subset.save_font(font, str(OUT), options)
    print(f"{len(chars)} characters -> {OUT} ({OUT.stat().st_size} bytes)")


if __name__ == "__main__":
    main()
