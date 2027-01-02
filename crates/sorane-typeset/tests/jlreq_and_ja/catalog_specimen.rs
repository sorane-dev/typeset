// SPDX-License-Identifier: MIT OR Apache-2.0

use sorane_typeset::{
    catalog::{paginate_catalog, parse_catalog_json, render_catalog_to_pdf},
    font::FontBundle,
    layout::DrawItem,
    pdf::{PdfMetadata, PdfOptions},
};

fn build_test_fonts() -> FontBundle {
    let font_bytes = load_test_font();
    let mut fonts = FontBundle::new();
    let _ = fonts
        .add_named_font("文選明朝", 400, false, font_bytes.clone(), 0)
        .expect("load font");
    let _ = fonts
        .add_named_font("UI Sans", 400, false, font_bytes.clone(), 0)
        .expect("load ui font");
    let _ = fonts
        .add_named_font("Mono", 400, false, font_bytes, 0)
        .expect("load mono font");
    fonts
}

fn page_texts(page: &sorane_typeset::layout::PageFragment) -> Vec<String> {
    page.items
        .iter()
        .filter_map(|ti| match &ti.item {
            DrawItem::TextRun { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

fn load_test_font() -> Vec<u8> {
    for path in [
        "/usr/share/fonts/opentype/ipafont-gothic/ipag.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        "/Users/masanork/Library/Fonts/IBMPlexSansJP-Regular.otf",
        "/System/Library/Fonts/Supplemental/Arial.ttf",
    ] {
        if let Ok(bytes) = std::fs::read(path) {
            return bytes;
        }
    }
    panic!("no test font found");
}

#[test]
fn catalog_pagination_and_pdf_are_deterministic() {
    let fonts = build_test_fonts();

    let json = r#"{
      "title": "Test Catalog",
      "subtitle": "Grid + Variant Groups",
      "edition": "v0.1",
      "license_note": "Test attribution notice",
      "page": { "size": "A4", "columns": 4, "rows": 2 },
      "typography": { "glyph_family": "文選明朝", "ui_family": "UI Sans", "mono_family": "Mono", "glyph_size_pt": 20.0 },
      "sections": [
        {
          "kind": "grid",
          "title": "Part I",
          "thumb_label": "P1",
          "entries": [
            { "id": "A001", "glyph": "A", "codepoint": "U+0041", "badge": "B", "sub_line": "base", "tone": "default" },
            { "id": "A002", "glyph": "B", "codepoint": "U+0042", "badge": "V", "sub_line": "ivs", "tone": "ivs" },
            { "id": "A003", "glyph": "C", "codepoint": "U+0043", "badge": "G", "sub_line": "gj", "tone": "gj" }
          ]
        },
        {
          "kind": "variant-groups",
          "title": "Part II",
          "thumb_label": "VG",
          "chips_per_row": 4,
          "groups": [
            {
              "head_glyph": "A",
              "head_codepoint": "U+0041",
              "head_label": "Latin A",
              "note": "sample",
              "members": [
                { "id": "A001", "glyph": "A", "codepoint": "U+0041", "tag": "DEF", "tone": "default" },
                { "id": "A002", "glyph": "a", "codepoint": "U+0061", "tag": "ALT", "tone": "ivs" }
              ]
            }
          ]
        }
      ]
    }"#;

    let doc = parse_catalog_json(json).expect("parse catalog json");
    let tree = paginate_catalog(&doc, &fonts).expect("paginate catalog");
    assert_eq!(tree.pages.len(), 3, "cover + 1 grid page + 1 variant page");
    assert_eq!(tree.outlines.len(), 2, "one outline per section");

    let opts = PdfOptions::default();
    let meta = PdfMetadata::default();
    let pdf1 = render_catalog_to_pdf(&doc, &fonts, &opts, &meta).expect("render pdf 1");
    let pdf2 = render_catalog_to_pdf(&doc, &fonts, &opts, &meta).expect("render pdf 2");
    assert_eq!(pdf1, pdf2, "catalog PDF output must be deterministic");
    assert!(pdf1.starts_with(b"%PDF-"));
}

#[test]
fn catalog_anchors_links_outlines_wrap_and_continuation() {
    let fonts = build_test_fonts();

    let mut members = Vec::new();
    for i in 0..120 {
        members.push(serde_json::json!({
            "id": format!("MJ{:06}", i + 1),
            "glyph": "A",
            "codepoint": format!("U+{:04X}", 0x0041 + (i % 26)),
            "tag": if i == 0 { "DEF" } else { "IVS" },
            "tone": if i == 0 { "default" } else { "ivs" }
        }));
    }

    let doc_json = serde_json::json!({
        "title": "Sample Catalog with PUP\nand Long Subtitle Title",
        "subtitle": "Testing CC BY-SA 2.1 JP wrapping behavior",
        "edition": "v1.0",
        "license_note": "This catalog includes administrative standard character data, PUP backward-compatibility tables, and CC BY-SA 2.1 JP attribution notice with long English acronyms like MJIH00201 and MJSU1.2.0.",
        "page": { "size": "A4", "columns": 4, "rows": 2 },
        "typography": { "glyph_family": "文選明朝", "ui_family": "UI Sans", "mono_family": "Mono", "glyph_size_pt": 20.0 },
        "sections": [
            {
                "kind": "grid",
                "title": "Part I",
                "thumb_label": "MJ",
                "entries": [
                    {
                        "id": "MJ000001",
                        "glyph": "A",
                        "codepoint": "U+0041",
                        "badge": "J1",
                        "sub_line": "-> A",
                        "tone": "default",
                        "group_key": "U+0041",
                        "outline_marker": "MJ000001-"
                    },
                    {
                        "id": "MJ000002",
                        "glyph": "B",
                        "codepoint": "U+0042",
                        "badge": "J1",
                        "sub_line": "base",
                        "tone": "ivs"
                    }
                ]
            },
            {
                "kind": "variant-groups",
                "title": "Part II",
                "thumb_label": "VG",
                "chips_per_row": 8,
                "groups": [
                    {
                        "head_glyph": "A",
                        "head_codepoint": "U+0041",
                        "head_label": "Latin A",
                        "note": "120 variants",
                        "outline_marker": "Group U+0041",
                        "members": members
                    }
                ]
            }
        ]
    });

    let doc = parse_catalog_json(&doc_json.to_string()).expect("parse catalog json");
    let tree = paginate_catalog(&doc, &fonts).expect("paginate catalog");

    // 1. Anchors registered for sections, Part I entries, and Part II groups.
    assert!(tree.anchors.contains_key("sec-0"));
    assert!(tree.anchors.contains_key("sec-1"));
    assert!(tree.anchors.contains_key("MJ000001"));
    assert!(tree.anchors.contains_key("MJ000002"));
    assert!(tree.anchors.contains_key("group-U+0041"));

    // 2. Second-level outlines emitted at exact marker positions.
    let level2: Vec<&str> = tree
        .outlines
        .iter()
        .filter(|o| o.level == 2)
        .map(|o| o.title.as_str())
        .collect();
    assert_eq!(level2, vec!["MJ000001-", "Group U+0041"]);

    // 3. Variant group with 120 members spans multiple pages with （承前） header.
    assert!(
        tree.pages.len() >= 4,
        "expected cover + grid + multi-page variant group, got {}",
        tree.pages.len()
    );
    let has_cont = tree.pages[2..]
        .iter()
        .any(|p| page_texts(p).iter().any(|t| t.contains("（承前）")));
    assert!(
        has_cont,
        "expected continuation header （承前） on overflow page"
    );

    // 4. Cover title honors explicit newline and license note keeps ASCII tokens intact.
    let cover_texts = page_texts(&tree.pages[0]);
    assert!(
        cover_texts.iter().any(|t| t == "Sample Catalog with PUP"),
        "title should honor explicit newline before 'and Long Subtitle Title': {cover_texts:?}"
    );
    assert!(
        cover_texts.iter().any(|t| t.contains("CC BY-SA")),
        "license note should keep CC BY-SA intact: {cover_texts:?}"
    );
    assert!(
        cover_texts.iter().any(|t| t.contains("PUP")),
        "license note should keep PUP intact: {cover_texts:?}"
    );

    // 5. Internal links emitted on FragmentTree and in PDF bytes (/Link annotations).
    let hrefs: Vec<String> = tree
        .pages
        .iter()
        .flat_map(|p| p.items.iter())
        .filter_map(|ti| match &ti.item {
            DrawItem::TextRun { href, .. } => href.clone(),
            _ => None,
        })
        .collect();
    assert!(hrefs.iter().any(|h| h == "#sec-0"));
    assert!(hrefs.iter().any(|h| h == "#sec-1"));
    assert!(hrefs.iter().any(|h| h == "#group-U+0041"));
    assert!(hrefs.iter().any(|h| h == "#MJ000001"));
    assert!(hrefs.iter().any(|h| h == "#MJ000002"));

    let pdf = render_catalog_to_pdf(
        &doc,
        &fonts,
        &PdfOptions::default(),
        &PdfMetadata::default(),
    )
    .expect("render pdf");
    let link_count = pdf.windows(5).filter(|w| *w == b"/Link").count();
    assert!(
        link_count >= 4,
        "expected internal PDF /Link annotations (cover + grid + chips), got {link_count}"
    );
}

#[test]
fn catalog_compact_columns_packs_2_and_3_lanes_and_preserves_anchors() {
    let fonts = build_test_fonts();

    let make_group = |idx: usize, count: usize, marker: Option<&str>| {
        let members: Vec<_> = (0..count)
            .map(|m| {
                serde_json::json!({
                    "id": format!("MJ{:06}", idx * 10 + m + 1),
                    "glyph": "A",
                    "codepoint": format!("U+{:04X}", 0x4E00 + idx),
                    "tag": if m == 0 { "既定" } else { "異体" },
                    "tone": if m == 0 { "default" } else { "ivs" }
                })
            })
            .collect();
        let mut g = serde_json::json!({
            "head_glyph": "A",
            "head_codepoint": format!("U+{:04X}", 0x4E00 + idx),
            "head_label": "J1",
            "note": format!("異体 {}", count.saturating_sub(1)),
            "members": members
        });
        if let Some(m) = marker {
            g["outline_marker"] = serde_json::json!(m);
        }
        g
    };

    let mut groups = vec![
        make_group(0, 6, Some("6字以上")),
        make_group(1, 5, Some("4〜5字（2段組）")),
        make_group(2, 5, None),
        make_group(3, 4, None),
        make_group(4, 4, None),
    ];
    for i in 0..6 {
        groups.push(make_group(5 + i, 3, (i == 0).then_some("2〜3字（3段組）")));
    }
    for i in 0..6 {
        groups.push(make_group(11 + i, 2, None));
    }
    assert_eq!(groups.len(), 17);

    let make_doc = |compact: bool| {
        let json = serde_json::json!({
            "title": "Compact Columns Test",
            "page": { "size": "A4", "columns": 9, "rows": 10 },
            "typography": { "glyph_family": "文選明朝", "ui_family": "UI Sans", "mono_family": "Mono", "glyph_size_pt": 22.0 },
            "sections": [
                {
                    "kind": "variant-groups",
                    "title": "Part II",
                    "thumb_label": "異体",
                    "chips_per_row": 8,
                    "compact_columns": compact,
                    "groups": groups
                }
            ]
        });
        parse_catalog_json(&json.to_string()).expect("parse catalog json")
    };

    let doc_wide = make_doc(false);
    let doc_compact = make_doc(true);
    let tree_wide = paginate_catalog(&doc_wide, &fonts).expect("paginate wide");
    let tree_compact = paginate_catalog(&doc_compact, &fonts).expect("paginate compact");

    assert!(
        tree_compact.pages.len() < tree_wide.pages.len(),
        "compact columns ({}) should use fewer pages than 1-column ({})",
        tree_compact.pages.len(),
        tree_wide.pages.len()
    );
    for idx in 0..17 {
        let key = format!("group-U+{:04X}", 0x4E00 + idx);
        assert!(
            tree_compact.anchors.contains_key(&key),
            "missing anchor {key}"
        );
    }
    let level2: Vec<&str> = tree_compact
        .outlines
        .iter()
        .filter(|o| o.level == 2)
        .map(|o| o.title.as_str())
        .collect();
    assert_eq!(
        level2,
        vec!["6字以上", "4〜5字（2段組）", "2〜3字（3段組）"]
    );

    let pdf1 = render_catalog_to_pdf(
        &doc_compact,
        &fonts,
        &PdfOptions::default(),
        &PdfMetadata::default(),
    )
    .expect("render compact pdf 1");
    let pdf2 = render_catalog_to_pdf(
        &doc_compact,
        &fonts,
        &PdfOptions::default(),
        &PdfMetadata::default(),
    )
    .expect("render compact pdf 2");
    assert_eq!(
        pdf1, pdf2,
        "compact catalog PDF output must be deterministic"
    );
}
