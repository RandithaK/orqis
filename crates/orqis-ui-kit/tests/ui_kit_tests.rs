use std::collections::HashSet;

use gpui::{AssetSource, TestAppContext};
use orqis_ui_kit::{
    create_head_mesh, gaussian, parse_markdown, project_point, register_orqis_fonts, rgb_u8,
    surface_point, AssistantVisualState, MarkdownBlock, OrqisAssetSource, OrqisIcon, OrqisTheme,
    TableAlign, ThemeMode, ThemeRgbTokens, BRAND_MARK_PATH, EMBEDDED_FONTS, FONT_MONO, FONT_SANS,
};

#[test]
fn light_and_dark_rgb_tokens_match_index_css_exactly() {
    let light = ThemeRgbTokens::LIGHT;
    assert_eq!(light.bg, (246, 247, 246));
    assert_eq!(light.surface, (255, 255, 255));
    assert_eq!(light.surface_2, (243, 245, 244));
    assert_eq!(light.surface_3, (234, 237, 235));
    assert_eq!(light.border, (228, 231, 229));
    assert_eq!(light.text, (22, 27, 24));
    assert_eq!(light.muted, (98, 108, 102));
    assert_eq!(light.faint, (146, 154, 149));
    assert_eq!(light.brand, (30, 125, 79));
    assert_eq!(light.brand_strong, (22, 102, 63));
    assert_eq!(light.brand_soft, (226, 243, 232));
    assert_eq!(light.brand_ink, (21, 98, 60));
    assert_eq!(light.on_brand, (255, 255, 255));
    assert_eq!(light.info, (37, 99, 199));
    assert_eq!(light.info_soft, (230, 239, 252));
    assert_eq!(light.warn, (166, 104, 0));
    assert_eq!(light.warn_soft, (253, 243, 222));
    assert_eq!(light.danger, (196, 48, 49));
    assert_eq!(light.danger_soft, (252, 233, 233));
    assert_eq!(light.series_1, (0x25, 0x7d, 0xe0));
    assert_eq!(light.series_2, (0xf4, 0x72, 0x30));
    assert_eq!(light.series_3, (0x00, 0xb8, 0x94));
    assert_eq!(light.grid, (0xe7, 0xe7, 0xe7));
    assert_eq!(light.axis, (0xc2, 0xc2, 0xc2));

    let dark = ThemeRgbTokens::DARK;
    assert_eq!(dark.bg, (14, 17, 15));
    assert_eq!(dark.surface, (22, 26, 24));
    assert_eq!(dark.surface_2, (29, 34, 31));
    assert_eq!(dark.surface_3, (38, 44, 41));
    assert_eq!(dark.border, (42, 49, 45));
    assert_eq!(dark.text, (232, 236, 233));
    assert_eq!(dark.muted, (156, 166, 160));
    assert_eq!(dark.faint, (112, 121, 116));
    assert_eq!(dark.brand, (62, 178, 116));
    assert_eq!(dark.brand_strong, (86, 196, 136));
    assert_eq!(dark.brand_soft, (27, 52, 39));
    assert_eq!(dark.brand_ink, (118, 214, 160));
    assert_eq!(dark.on_brand, (8, 20, 13));
    assert_eq!(dark.info, (110, 160, 240));
    assert_eq!(dark.info_soft, (28, 40, 62));
    assert_eq!(dark.warn, (240, 180, 60));
    assert_eq!(dark.warn_soft, (56, 44, 20));
    assert_eq!(dark.danger, (240, 110, 110));
    assert_eq!(dark.danger_soft, (62, 28, 28));
    assert_eq!(dark.series_1, (0x33, 0x8c, 0xed));
    assert_eq!(dark.series_2, (0xe7, 0x66, 0x24));
    assert_eq!(dark.series_3, (0x00, 0xa8, 0x88));
    assert_eq!(dark.grid, (0x30, 0x30, 0x30));
    assert_eq!(dark.axis, (0x47, 0x47, 0x47));

    let lt = OrqisTheme::light();
    let dk = OrqisTheme::dark();
    assert_eq!(lt.brand, rgb_u8(30, 125, 79));
    assert_eq!(dk.brand, rgb_u8(62, 178, 116));
    assert_eq!(lt.line(), lt.border);
    assert_eq!(lt.ink(), lt.text);
    assert_eq!(FONT_SANS, "Inter");
    assert_eq!(FONT_MONO, "JetBrains Mono");
}

#[test]
fn all_107_lucide_icons_load_valid_non_empty_svgs_via_asset_source() {
    assert_eq!(OrqisIcon::ALL.len(), 107);
    let source = OrqisAssetSource;

    let mut seen_variants = HashSet::new();
    let mut seen_paths = HashSet::new();

    for &icon in OrqisIcon::ALL {
        assert!(
            seen_variants.insert(icon),
            "duplicate OrqisIcon variant {icon:?}"
        );
        let path = icon.asset_path();
        assert!(seen_paths.insert(path), "duplicate icon path {path}");
        assert_eq!(OrqisIcon::from_asset_path(path), Some(icon));

        let loaded = source
            .load(path)
            .expect("asset source load")
            .unwrap_or_else(|| panic!("missing icon asset {path}"));
        assert!(!loaded.is_empty(), "empty icon SVG at {path}");
        assert_eq!(loaded.as_ref(), icon.svg_bytes());

        let svg_text = std::str::from_utf8(&loaded)
            .unwrap_or_else(|e| panic!("non-UTF8 icon SVG at {path}: {e}"));
        assert!(svg_text.contains("<svg"), "missing <svg in {path}");
        assert!(svg_text.contains("</svg>"), "missing </svg> in {path}");
        assert!(svg_text.contains("lucide"), "expected lucide SVG in {path}");
    }

    let listed_icons = source.list("icons").expect("list icons");
    assert_eq!(listed_icons.len(), 107);
}

#[test]
fn brand_mark_and_embedded_ttf_fonts_load_non_empty() {
    let source = OrqisAssetSource;

    let mark = source
        .load(BRAND_MARK_PATH)
        .expect("load brand mark")
        .expect("brand mark exists");
    assert!(!mark.is_empty());
    let mark_str = std::str::from_utf8(&mark).expect("brand mark UTF-8");
    assert!(mark_str.contains("<svg"));
    assert!(mark_str.contains("Orqis Loom mark"));

    assert_eq!(EMBEDDED_FONTS.len(), 6);
    for (font_path, embedded_bytes) in EMBEDDED_FONTS {
        let loaded = source
            .load(font_path)
            .expect("load font")
            .unwrap_or_else(|| panic!("missing font {font_path}"));
        assert!(!loaded.is_empty(), "empty font {font_path}");
        assert_eq!(loaded.as_ref(), *embedded_bytes);
        // TrueType SFNT signature: 0x00010000 or 'OTTO' or 'true'
        let sig = &loaded[0..4];
        assert!(
            sig == [0x00, 0x01, 0x00, 0x00] || sig == b"OTTO" || sig == b"true",
            "unexpected font signature {sig:?} for {font_path}"
        );
    }

    assert_eq!(source.list("").expect("list root").len(), 1 + 107 + 6);
}

#[gpui::test]
fn gpui_theme_installation_and_font_registration(cx: &mut TestAppContext) {
    cx.update(|cx| {
        register_orqis_fonts(cx);
        OrqisTheme::install(ThemeMode::Light, cx);
        assert_eq!(OrqisTheme::global(cx).mode, ThemeMode::Light);
        assert_eq!(OrqisTheme::global(cx).raw, ThemeRgbTokens::LIGHT);

        OrqisTheme::set_mode(ThemeMode::Dark, cx);
        assert_eq!(OrqisTheme::global(cx).mode, ThemeMode::Dark);
        assert_eq!(OrqisTheme::global(cx).raw, ThemeRgbTokens::DARK);
    });
}

#[test]
fn gfm_markdown_parser_handles_headings_tables_codeblocks_tasklists_and_strikethrough() {
    let md = r#"# Title

## Subtitle

Some **bold**, *italic*, ~~old~~, `inline_code`, and [link](https://example.com).

- [x] Done task
- [ ] Open task

> Quoted line

```rust
fn main() {
    println!("hi");
}
```

| Model | TPS | Notes |
| :--- | ---: | :---: |
| Qwen | 52.4 | ~~slow~~ fast |

---
"#;

    let blocks = parse_markdown(md);
    assert!(matches!(
        &blocks[0],
        MarkdownBlock::Heading { level: 1, spans } if spans[0].text == "Title"
    ));
    assert!(matches!(
        &blocks[1],
        MarkdownBlock::Heading { level: 2, spans } if spans[0].text == "Subtitle"
    ));

    let MarkdownBlock::Paragraph(p) = &blocks[2] else {
        panic!("expected paragraph, got {:?}", blocks[2]);
    };
    assert!(p.iter().any(|s| s.bold && s.text == "bold"));
    assert!(p.iter().any(|s| s.italic && s.text == "italic"));
    assert!(p.iter().any(|s| s.strikethrough && s.text == "old"));
    assert!(p.iter().any(|s| s.code && s.text == "inline_code"));
    assert!(p
        .iter()
        .any(|s| s.link.as_deref() == Some("https://example.com") && s.text == "link"));

    let MarkdownBlock::List { ordered, items, .. } = &blocks[3] else {
        panic!("expected tasklist, got {:?}", blocks[3]);
    };
    assert!(!ordered);
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].checked, Some(true));
    assert_eq!(items[1].checked, Some(false));

    assert!(matches!(&blocks[4], MarkdownBlock::Blockquote(inner) if !inner.is_empty()));

    let MarkdownBlock::CodeBlock { lang, code } = &blocks[5] else {
        panic!("expected codeblock, got {:?}", blocks[5]);
    };
    assert_eq!(lang.as_deref(), Some("rust"));
    assert!(code.contains("println!(\"hi\")"));

    let MarkdownBlock::Table {
        alignments,
        headers,
        rows,
    } = &blocks[6]
    else {
        panic!("expected table, got {:?}", blocks[6]);
    };
    assert_eq!(
        alignments,
        &[TableAlign::Left, TableAlign::Right, TableAlign::Center]
    );
    assert_eq!(headers.len(), 3);
    assert_eq!(rows.len(), 1);
    assert!(rows[0][2]
        .iter()
        .any(|s| s.strikethrough && s.text == "slow"));

    assert!(matches!(&blocks[7], MarkdownBlock::Rule));
}

#[test]
fn assistant_face_mesh_has_54_wires_and_projects_finite_coordinates() {
    let mesh = create_head_mesh();
    assert_eq!(mesh.len(), 22 + 32);

    // First 22 wires: latitude rows with 49 points each
    for wire in &mesh[..22] {
        assert_eq!(wire.points.len(), 49);
        assert!((wire.emphasis - 0.48).abs() < 1e-6);
    }
    // Next 32 wires: meridian columns with 35 points each
    for wire in &mesh[22..] {
        assert_eq!(wire.points.len(), 35);
        assert!((wire.emphasis - 0.36).abs() < 1e-6);
    }

    for wire in &mesh {
        for &pt in &wire.points {
            assert!(pt.iter().all(|v| v.is_finite()));
            for size in [56.0_f32, 112.0_f32] {
                let projected = project_point(pt, -0.16, 0.035, size, 10.0, 20.0);
                assert!(projected.iter().all(|v| v.is_finite()));
                assert!(projected[0] > 0.0 && projected[0] < 10.0 + size);
                assert!(projected[1] > 0.0 && projected[1] < 20.0 + size);
            }
        }
    }

    assert!((gaussian(0.0, 1.0) - 1.0).abs() < 1e-6);
    let nose = surface_point(0.23, 0.0);
    assert!(nose[2] > 0.5);
    assert_eq!(
        AssistantVisualState::from_status_str("speaking"),
        AssistantVisualState::Speaking
    );
    assert!(AssistantVisualState::Thinking.is_processing());
}
