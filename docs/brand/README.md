# Orqis identity: Loom

Loom is the selected Orqis mark. Two interlocking paths form an open O: separate agents
and tools working in one local workspace. The mark replaces the earlier leaf icon.

![Loom mark, wordmark and icon sizes](../../assets/brand/preview.png)

## Assets

| Asset | File |
|---|---|
| Master vector geometry | [orqis-mark.svg](../../assets/brand/orqis-mark.svg) |
| White mark | [orqis-mark-white.svg](../../assets/brand/orqis-mark-white.svg) |
| Wordmark for light backgrounds | [orqis-wordmark.svg](../../assets/brand/orqis-wordmark.svg) |
| Wordmark for dark backgrounds | [orqis-wordmark-dark.svg](../../assets/brand/orqis-wordmark-dark.svg) |
| App tile vector | [orqis-app.svg](../../assets/brand/orqis-app.svg) |
| 512-pixel app icon | [orqis-icon.png](../../assets/brand/orqis-icon.png) |
| Cross-platform app icons (`.ico`, `.icns`, `.png`) | `assets/brand/icon.{ico,icns,png}` |
| Chrome/Edge icons, 16/32/48/128 pixels | `apps/browser-extension/icons/` |

The master SVG is the source of truth. `orqis-ui-kit` embeds `orqis-mark.svg` and renders it tinted with `theme.brand`. Exports use green `#1E7D4F`, white, or mint `#76D6A0` on a dark surface. The wordmark requests Inter with system UI fallbacks; it does not embed a font file.

## Use

- Keep the two paths together and preserve their proportions and diagonal gaps.
- Use a clear background and at least one path-width of space around the visible mark.
- Use the app tile for desktop installer and browser extension icons, and the standalone mark beside text.
- Keep display marks at least 16 pixels high; avoid extra detail, gradients and shadows.

Source art and generated assets follow the repository's [Apache-2.0 license](../../LICENSE).

The original Electron SVG-to-ICO export script is archived at [legacy/scripts/build-icons.cjs](../../legacy/scripts/build-icons.cjs) for reference. The [original concepts](concepts/README.md) remain as design history.
