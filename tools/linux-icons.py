"""Makes ui/fonts/DimlyIcons.ttf, the icons on Linux: the Material Symbols that stand for the Segoe
Fluent Icons Dimly uses, at the same code points. Needs fonttools.
Usage: python tools/linux-icons.py "MaterialSymbolsRounded[FILL,GRAD,opsz,wght].ttf"
"""
import sys
from fontTools.subset import Options, Subsetter
from fontTools.ttLib import TTFont
from fontTools.varLib.instancer import instantiateVariableFont

ICONS = {
    0xE706: "light_mode",
    0xE708: "dark_mode",
    0xE70D: "keyboard_arrow_down",
    0xE70E: "keyboard_arrow_up",
    0xE710: "add",
    0xE711: "close",
    0xE713: "settings",
    0xE71B: "link",
    0xE71D: "apps",
    0xE721: "search",
    0xE72C: "refresh",
    0xE734: "star",
    0xE738: "remove",
    0xE73E: "check",
    0xE74D: "delete",
    0xE765: "keyboard",
    0xE7E8: "power_settings_new",
    0xE7F4: "desktop_windows",
    0xE823: "schedule",
    0xE8CB: "swap_vert",
    0xE946: "info",
    0xE962: "mouse",
    0xEC8A: "brightness_low",
}
NAME = "Dimly Icons"

font = TTFont(sys.argv[1])
for table in font["cmap"].tables:
    if table.isUnicode():
        table.cmap = dict(ICONS) if table.format != 14 else {}
font = instantiateVariableFont(font, {"FILL": 0, "GRAD": 0, "opsz": 20, "wght": 400})
options = Options(layout_features=[], name_IDs=[0, 1, 2, 3, 4, 5, 6, 13, 14], notdef_outline=True)
subsetter = Subsetter(options)
subsetter.populate(unicodes=ICONS)
subsetter.subset(font)
names = font["name"]
for id, text in {
    1: NAME,
    2: "Regular",
    3: f"{NAME}, a modified subset of Material Symbols Rounded",
    4: NAME,
    6: NAME.replace(" ", ""),
    13: "Licensed under the Apache License, Version 2.0",
    14: "https://www.apache.org/licenses/LICENSE-2.0",
}.items():
    names.setName(text, id, 3, 1, 0x409)
font.save("ui/fonts/DimlyIcons.ttf")
