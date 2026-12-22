# Theme folders

A theme folder can change the interface font, text size, colours and icons of folders and files. Pick one in
Settings › Appearance › Theme folder; "Open the themes folder" there shows where they live
(`%APPDATA%\rustyfiles\themes\`, or the portable copy's own folder).

```
themes\
  Nord\
    theme.toml
    fonts\
      JadeSans-Regular.ttf
      JadeSans-Bold.ttf
    icons\
      folder.svg
      file.svg
      pdf.png
      zip.svg
```

## Font and text size

Put either or both settings at the top of `theme.toml`, before `[dark]` or `[light]`.
They apply to both modes. A theme can contain just these settings.

```toml
font = "Jade Sans"
text_percent = 112
```

Use the font's internal family name, not a filename or path. Installed families and
the built-in Inal Sans take precedence. For a family that is not installed, put its
`.ttf` or `.otf` files directly in `fonts/` next to `theme.toml`. Include the weights
you need, such as Regular and Bold. Only share fonts you have permission to redistribute.

Rustyfiles reads the files in the background and loads matching faces into this process
only. It does not install them in Windows or add them to the personal font picker.
The first loaded version of a family stays in memory until exit. Restart rustyfiles
after replacing its files or to use another version of the same family.
Subfolders, links, font collections and unreadable files are skipped. The scan stops
after 256 directory entries, 64 MiB of font data or 32 matching faces.

`text_percent` is an integer from 75 to 125,
where 100 is normal and 112 corresponds to Large. It scales the interface text, including menus.

The theme overrides each setting independently while selected. An omitted or invalid value
keeps your personal setting, as does a font that is unavailable. Switch off the theme folder
to use both personal settings again.

## Colours: `theme.toml`

Two tables, `[dark]` and `[light]`, for rustyfiles' dark and light theme (one of them is enough).
Each key is one of the palette's colours, each value `#RRGGBB` or `#RRGGBBAA`. A colour you leave
out keeps rustyfiles' own.

```toml
[dark]
accent = "#88C0D0"
accent_text = "#2E3440"
window_bg = "#2E3440"
content_bg = "#3B4252CC"
sidebar_bg = "#2E3440"
text = "#ECEFF4"
text_secondary = "#D8DEE9"
selection = "#88C0D040"
selection_border = "#88C0D0"

[light]
accent = "#5E81AC"
```

The keys: `window_bg`, `titlebar_bg`, `sidebar_bg`, `content_bg`, `address_bar_bg`, `card_bg`, `bar_bg`, `tile_bg`,
`tile_hover`, `border`, `divider`, `text`, `text_secondary`, `text_tertiary`, `accent`, `accent_text`,
`hover`, `pressed`, `selection`, `selection_border`, `tab_active`, `danger`.

With Mica or HyperGlass as the background material, the backgrounds stay partly see-through;
choose Settings › Appearance › Background material › Solid to see a theme's backgrounds as they are.

A ready example: [`docs/themes/Solarized`](themes/Solarized/theme.toml) holds Solarized Dark and Light. Copy the
`Solarized` folder into the themes folder and pick it.

## Complete themes in the Add-ons store

The store accepts a single palette as before. For a bundle, point the same
`file.url` at a file ending in `.zip` and set `file.sha256` to the digest of
the whole ZIP. Put `theme.toml` at the archive root, without a wrapper directory.
Keep at least one valid palette colour, a font or a text size. Icon PNGs are at most 1024 × 1024. Optional assets include `background.png`,
`preview.png`, `icons/` (see below), and `NOTICE.txt`, `LICENSE` or `LICENSE.txt`.
Font files in `fonts/` (.ttf, .otf and LICENSE.txt) travel as data only.
Use letters and digits from ASCII, hyphens and underscores for icon stems
(up to 64 characters). Use lowercase extensions.

```toml
[appearance]
background_image = "background.png"
background_opacity = 0.15
backdrop = "acrylic"
menu_material = "automatic"
accent_active_tab = false
accent_address_bar = false
```

Install verifies and stages the files. Apply activates the folder. The optional
`[appearance]` table replaces the window image (omit the image to clear it).
Visibility ranges from 0.05 to 0.60. Materials are `mica`, `micaalt`, `acrylic`,
`solid` and `glass`. Menus also accept `automatic`. Omitted controls keep their
personal values. Switching folders or removing the active theme restores the
previous values for the controls it changed. The Windows wallpaper stays unchanged.

The store refuses existing destination folders, links and unexpected entries.
Limits are 64 MiB downloaded, 96 MiB unpacked and 1024 entries. Allow 256 KiB for
the palette or each notice, 32 MiB for the background, 4 MiB for the preview,
2 MiB per icon and 16 MiB per font. PNGs must fit 8192 pixels per side and 36 MP.

For a thumbnail before installation, the catalogue entry can carry an optional
`preview` string containing `thumbnail:` followed by the hexadecimal bytes of a
small JPEG (up to 64 KiB before encoding). Otherwise the store shows the colour
strip. Keep the entire catalogue below 8 MiB. Test with a local
`RUSTYFILES_THEMES_MANIFEST`, separate `RUSTYFILES_CONFIG_DIR` and unique
`RUSTYFILES_INSTANCE`, then open `rustyfiles --settings=addons`.

## Icons: `icons\`

Pictures in `.svg`, `.png` or `.ico`, named for what they stand for:

- `folder`: every folder;
- an extension (`pdf`, `zip`, `mp4` ...): files of that type;
- `file`: every other file.

A program's own icon (an `.exe`'s, a shortcut's) stays, unless the theme has a picture for exactly
its extension (`exe.svg`, `lnk.svg`). Pictures and videos keep their previews. Icon packs such as
Papirus come as SVG files that can be copied in and renamed this way.

Freedesktop packs are a separate setting, `Settings › Appearance › Icon theme`. When both are set,
this theme folder's pictures win and the pack fills what this folder does not define.

## Themes from the community

People share their themes in the theme-sharing channel of the [rustyfiles Discord](https://discord.gg/rustyfiles).
Each theme goes in its own folder under `themes\` and pick it in Settings › Appearance › Theme folder.

- [Catppuccin](https://discord.com/channels/1568794266015244319/1579612608552636537/1579626855357612043)
  (unofficial) by chip: every flavour and accent, 56 themes in one zip (the dark flavours come with their light variant: pick the light theme in Settings › Appearance).
