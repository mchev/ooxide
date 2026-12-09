//! What the builder turns each kind of HTML into, asserted on the WordprocessingML it writes.

mod common;

use common::{count, render, render_with};

const PIXEL_PNG: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

#[test]
fn adjoining_vertical_margins_collapse_into_paragraph_spacing() {
    let rendered = render(
        r#"<body style="margin:0"><p style="margin:20px 0">A</p><p style="margin:30px 0 10px">B</p></body>"#,
    );

    let body = rendered.body();
    // 20px, then max(20px, 30px), then 10px: 15 twips a px.
    assert!(
        body.contains(r#"<w:spacing w:before="300" w:after="0"/>"#),
        "{body}"
    );
    assert!(
        body.contains(r#"<w:spacing w:before="450" w:after="150"/>"#),
        "{body}"
    );
}

#[test]
fn word_paragraphs_keep_margins_line_height_and_defaults_as_written() {
    let options = ooxide::Options {
        word_paragraphs: true,
        ..ooxide::Options::default()
    };
    let rendered = render_with(
        r#"<body style="margin:0"><p style="margin:0 0 4pt;line-height:1.15;text-indent:0;text-align:left">A</p><p style="margin:8pt 0 4pt">B</p></body>"#,
        &options,
    );

    let body = rendered.body();
    // margin-bottom is the space after A and margin-top the space before B: nothing collapses.
    // A unitless line-height is a multiple of single spacing: 1.15 × 240.
    assert!(
        body.contains(r#"<w:spacing w:before="0" w:after="80" w:line="276" w:lineRule="auto"/>"#),
        "{body}"
    );
    assert!(
        body.contains(r#"<w:spacing w:before="160" w:after="80" w:line="240" w:lineRule="auto"/>"#),
        "{body}"
    );
    // Defaults are written, so that a template's default paragraph style cannot override them.
    assert!(
        body.contains(r#"<w:ind w:left="0" w:right="0" w:firstLine="0"/><w:jc w:val="left"/>"#),
        "{body}"
    );
}

#[test]
fn word_paragraphs_keep_an_empty_paragraph_as_a_blank_line() {
    let html = r#"<body style="margin:0"><p>A</p><p style="margin:0 0 10pt;font-size:12pt"></p><p>B</p></body>"#;
    let word = render_with(
        html,
        &ooxide::Options {
            word_paragraphs: true,
            ..ooxide::Options::default()
        },
    );
    let body = word.body();
    assert_eq!(count(body, "<w:p>") + count(body, "<w:p "), 3, "{body}");
    // The blank line keeps its own spacing and the size of its font.
    assert!(
        body.contains(r#"<w:spacing w:before="0" w:after="200""#),
        "{body}"
    );
    assert!(body.contains(r#"<w:sz w:val="24"/>"#), "{body}");

    let browser = render(html);
    let browser = browser.body();
    assert_eq!(
        count(browser, "<w:p>") + count(browser, "<w:p "),
        2,
        "{browser}"
    );
}

#[test]
fn a_decorated_box_of_text_becomes_a_bordered_shaded_paragraph() {
    let rendered = render(
        r#"<body style="margin:0"><div style="border:1px solid #f00;padding:8px;background:#eee">Boxed</div></body>"#,
    );

    let body = rendered.body();
    assert!(!body.contains("<w:tbl>"), "{body}");
    assert!(
        body.contains(r#"<w:top w:val="single" w:sz="6" w:space="6" w:color="FF0000"/>"#),
        "{body}"
    );
    assert!(body.contains(r#"<w:shd w:val="clear" w:color="auto" w:fill="EEEEEE"/>"#));
    // The text sits inside the padding and border: 9px on each side.
    assert!(
        body.contains(r#"<w:ind w:left="135" w:right="135"/>"#),
        "{body}"
    );
}

#[test]
fn a_box_holding_blocks_becomes_a_single_cell_table() {
    let rendered =
        render(r#"<div style="border:2px solid #000;padding:12px"><p>One</p><p>Two</p></div>"#);

    let body = rendered.body();
    assert_eq!(count(body, "<w:tbl>"), 1, "{body}");
    assert_eq!(count(body, "<w:tc>"), 1, "{body}");
    assert!(body.contains(r#"<w:left w:val="single" w:sz="12" w:space="0" w:color="000000"/>"#));
}

#[test]
fn nested_lists_use_numbering_levels_and_ordered_lists_keep_their_start() {
    let rendered = render(
        r#"<ul><li>One<ul><li>Nested</li></ul></li></ul><ol start="3" type="a"><li>Third</li></ol>"#,
    );

    let body = rendered.body();
    assert!(body.contains(r#"<w:ilvl w:val="0"/>"#));
    assert!(body.contains(r#"<w:ilvl w:val="1"/>"#));
    let numbering = rendered.part("word/numbering.xml");
    assert!(
        numbering.contains(r#"<w:lvlText w:val="○"/>"#),
        "{numbering}"
    );
    assert!(
        numbering.contains(r#"<w:start w:val="3"/><w:numFmt w:val="lowerLetter"/>"#),
        "{numbering}"
    );
}

#[test]
fn links_point_to_bookmarks_or_external_relationships() {
    let rendered = render(
        r##"<p><a href="#part">Go</a> or <a href="https://x.test/a?b=1&amp;c=2">away</a></p><h2 id="part">Part</h2>"##,
    );

    let body = rendered.body();
    assert!(body.contains(r#"<w:hyperlink w:anchor="part">"#), "{body}");
    assert!(
        body.contains(r#"<w:bookmarkStart w:id="1" w:name="part"/>"#),
        "{body}"
    );
    assert!(body.contains(r#"<w:hyperlink r:id="rIdL0">"#), "{body}");
    assert!(
        rendered
            .part("word/_rels/document.xml.rels")
            .contains(r#"TargetMode="External" Target="https://x.test/a?b=1&amp;c=2""#)
    );
}

#[test]
fn a_flex_row_becomes_a_borderless_table_with_gap_columns() {
    let rendered = render(
        r#"<body style="margin:0"><div style="display:flex;gap:16px"><div style="flex:1">L</div><div style="flex:1">R</div></div></body>"#,
    );

    let body = rendered.body();
    assert_eq!(count(body, "<w:tc>"), 3, "{body}");
    assert!(body.contains(r#"<w:gridCol w:w="240"/>"#), "{body}");
    let grid: Vec<&str> = body.matches(r#"<w:gridCol w:w="4"#).collect();
    assert_eq!(grid.len(), 2, "two equal flexible columns: {body}");
}

#[test]
fn grid_fractions_share_the_width_after_gaps() {
    let rendered = render(
        r#"<body style="margin:0"><div style="display:grid;grid-template-columns:1fr 2fr;gap:8px"><div>a</div><div>b</div><div>c</div></div></body>"#,
    );

    let body = rendered.body();
    let columns: Vec<i32> = body
        .split(r#"<w:gridCol w:w=""#)
        .skip(1)
        .map(|rest| rest[..rest.find('"').unwrap()].parse().unwrap())
        .collect();
    assert_eq!(columns.len(), 3, "{body}");
    assert_eq!(columns[1], 120);
    assert!((columns[2] - 2 * columns[0]).abs() <= 1, "{columns:?}");
    // Three items in two columns: two rows, with the row gap between them.
    assert_eq!(count(body, "<w:tr>"), 3, "{body}");
    assert_eq!(
        count(body, r#"w:line="120" w:lineRule="exact""#),
        3,
        "{body}"
    );
}

#[test]
fn a_picture_sized_in_percent_fits_its_cell_and_spanning_cells_keep_their_width() {
    let rendered = render(&format!(
        r#"<body style="margin:0"><table width="100%" cellpadding="0" cellspacing="0" style="border-collapse:collapse;width:100%"><tr><td width="33%"><img src="{PIXEL_PNG}" width="100%" style="width:100%;height:auto;display:block"></td><td width="67%" colspan="2"><p>Text beside the picture.</p></td></tr></table></body>"#
    ));

    let body = rendered.body();
    let columns: Vec<i64> = body
        .split(r#"<w:gridCol w:w=""#)
        .skip(1)
        .map(|rest| rest[..rest.find('"').unwrap()].parse().unwrap())
        .collect();
    let total: i64 = columns.iter().sum();
    assert_eq!(columns.len(), 3, "{body}");
    // The declared 33% / 67% split survives: the picture takes its cell's width, not the page's.
    assert!((columns[0] * 100 / total - 33).abs() <= 1, "{columns:?}");
    assert!(
        ((columns[1] + columns[2]) * 100 / total - 67).abs() <= 1,
        "{columns:?}"
    );
    let extent = body.split(r#"<wp:extent cx=""#).nth(1).unwrap();
    let width: i64 = extent[..extent.find('"').unwrap()].parse().unwrap();
    // EMU to twips: 635 a twip.
    assert!(
        width / 635 <= columns[0],
        "picture {width} EMU in a {} twips column",
        columns[0]
    );
}

#[test]
fn row_and_column_spans_merge_cells() {
    let rendered = render(
        r#"<table><tr><td rowspan="2">A</td><td colspan="2">B</td></tr><tr><td>C</td></tr></table>"#,
    );

    let body = rendered.body();
    assert!(body.contains(r#"<w:vMerge w:val="restart"/>"#), "{body}");
    assert!(body.contains("<w:vMerge/>"), "{body}");
    assert!(body.contains(r#"<w:gridSpan w:val="2"/>"#), "{body}");
    // The second row covers the three columns: merged cell, C, then a filler.
    let second_row = &body[body.rfind("<w:tr>").unwrap()..];
    assert_eq!(count(second_row, "<w:tc>"), 3, "{second_row}");
}

#[test]
fn page_rules_set_the_section_and_margin_boxes_become_the_footer() {
    let rendered = render(
        r#"<style>
            @page { size: A4 landscape; margin: 20mm;
                @bottom-right { content: "Page " counter(page) " / " counter(pages) } }
            h1 { break-before: page }
        </style><p>a</p><h1>Title</h1>"#,
    );

    let document = rendered.document();
    assert!(document.contains(r#"<w:pgSz w:w="16838" w:h="11906" w:orient="landscape"/>"#));
    assert!(document.contains(r#"w:top="1134" w:right="1134" w:bottom="1134" w:left="1134""#));
    assert!(document.contains("<w:pageBreakBefore/>"));
    assert!(document.contains(r#"<w:footerReference w:type="default" r:id="rIdFooter"/>"#));
    let footer = rendered.part("word/footer1.xml");
    assert!(footer.contains(r#"<w:jc w:val="right"/>"#), "{footer}");
    assert!(footer.contains(" PAGE "), "{footer}");
    assert!(footer.contains(" NUMPAGES "), "{footer}");
    assert_eq!(count(footer, r#"w:fldCharType="begin""#), 2);
}

#[test]
fn images_are_sized_by_css_and_missing_ones_fall_back_to_their_alt_text() {
    let rendered = render(&format!(
        r#"<p><img src="{PIXEL_PNG}" style="width:96px;height:48px" alt="Logo"><img src="missing.png" alt="Absent"></p>"#
    ));

    let body = rendered.body();
    assert!(
        body.contains(r#"<wp:extent cx="914400" cy="457200"/>"#),
        "{body}"
    );
    assert!(body.contains(r#"descr="Logo""#));
    assert!(body.contains("Absent"));
    assert!(rendered.has_diagnostic("image"));
}

#[test]
fn inline_svg_is_embedded_as_a_vector_with_the_page_css_baked_in() {
    let rendered = render(
        r#"<style>.icon { width: 24px; height: 24px; color: #2563eb } .solid { fill: currentColor }</style>
        <p><svg class="icon" fill="none" viewBox="0 0 24 24" stroke="currentColor"><path d="M0 0L24 24"/></svg>
        <svg class="icon solid" viewBox="0 0 20 20"><path d="M10 2L18 18H2Z"/></svg></p>"#,
    );

    let body = rendered.body();
    assert_eq!(count(body, "<asvg:svgBlip"), 2, "{body}");
    // 24px in EMU.
    assert!(
        body.contains(r#"<wp:extent cx="228600" cy="228600"/>"#),
        "{body}"
    );
    let svgs: Vec<String> = (0..4)
        .filter_map(|index| {
            let png = format!("word/media/image{index}.png");
            let svg = format!("word/media/image{index}.svg");
            (!rendered.parts.contains_key(&png))
                .then(|| rendered.parts.get(&svg).cloned())
                .flatten()
        })
        .collect();
    assert_eq!(svgs.len(), 2);
    assert!(svgs[0].contains(r##"stroke="#2563EB""##), "{}", svgs[0]);
    assert!(svgs[0].contains(r##"fill="none""##));
    assert!(svgs[1].contains("fill:#2563EB;"), "{}", svgs[1]);
    assert!(
        svgs.iter()
            .all(|svg| svg.contains(r#"width="24" height="24""#))
    );
}

#[test]
fn strict_mode_refuses_what_cannot_be_represented() {
    let options = ooxide::Options {
        strict: true,
        ..ooxide::Options::default()
    };

    let error = ooxide::render(r#"<img src="https://x.test/remote.png">"#, &options).unwrap_err();

    let ooxide::Error::Strict(diagnostics) = error else {
        panic!("expected a strict error, got {error:?}");
    };
    assert!(
        diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "image")
    );
    // Information alone does not fail a strict render.
    render_with("<p>Fine</p>", &options);
}

#[test]
fn the_schema_order_check_rejects_properties_word_would_refuse() {
    let wrong = r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:p><w:pPr><w:jc w:val="left"/><w:spacing/></w:pPr></w:p><w:tbl><w:tr><w:tc><w:tcPr/></w:tc></w:tr></w:tbl></w:document>"#;

    let problem = common::check_schema_order(&roxmltree::Document::parse(wrong).unwrap());

    assert_eq!(
        problem,
        Err("w:spacing is out of order in w:pPr".to_string())
    );
}

#[test]
fn utilities_beat_base_resets_and_renders_are_reproducible() {
    let html = r#"<style>
        @layer base { a { text-decoration: inherit; -webkit-text-decoration: inherit } div { border: inherit } }
        @layer utilities { .underline { text-decoration-line: underline } .line { border-bottom: 1px solid #000 } }
    </style><p><a href="https://x.test" class="underline">link</a></p><div class="line">boxed</div>"#;

    let first = render(html);

    let body = first.body();
    assert!(body.contains(r#"<w:u w:val="single"/>"#), "{body}");
    assert!(body.contains("<w:bottom"), "{body}");
    for _ in 0..30 {
        assert_eq!(render(html).document(), first.document());
    }
}

#[test]
fn a_first_page_rule_gives_the_cover_its_own_header_and_footer() {
    let rendered = render(
        r#"<style>
            @page { @top-center { content: "Running title" } @bottom-center { content: counter(page) } }
            @page :first { @top-center { content: none } @bottom-center { content: "Cover" } }
        </style><p>Body</p>"#,
    );

    let document = rendered.document();
    assert!(document.contains("<w:titlePg/>"), "{document}");
    assert!(document.contains(r#"w:type="first" r:id="rIdFooterFirst""#));
    // The first page has no header: Word shows none for a first-page section without one.
    assert!(!document.contains("rIdHeaderFirst"));
    assert!(rendered.part("word/header1.xml").contains("Running title"));
    assert!(rendered.part("word/footer2.xml").contains("Cover"));
    assert!(
        rendered
            .part("[Content_Types].xml")
            .contains("/word/footer2.xml")
    );
}

#[test]
fn meta_elements_become_document_properties() {
    let rendered = render(
        r#"<head><title>Review</title><meta name="Author" content="Operations &amp; co">
        <meta name="description" content="Costs <and> incidents"><meta name="keywords" content="a, b">
        <meta name="dcterms.subject" content="Operations"><meta name="dcterms.created" content="2026-12-05">
        <meta name="dcterms.modified" content="2026-12-06T10:00:00Z"></head><p>Text</p>"#,
    );

    let core = rendered.part("docProps/core.xml");
    for expected in [
        "<dc:title>Review</dc:title>",
        "<dc:creator>Operations &amp; co</dc:creator>",
        "<cp:lastModifiedBy>Operations &amp; co</cp:lastModifiedBy>",
        "<dc:description>Costs &lt;and&gt; incidents</dc:description>",
        "<cp:keywords>a, b</cp:keywords>",
        "<dc:subject>Operations</dc:subject>",
        r#"<dcterms:created xsi:type="dcterms:W3CDTF">2026-12-05</dcterms:created>"#,
        r#"<dcterms:modified xsi:type="dcterms:W3CDTF">2026-12-06T10:00:00Z</dcterms:modified>"#,
    ] {
        assert!(core.contains(expected), "{expected}: {core}");
    }
}

#[test]
fn absent_or_invalid_metadata_writes_nothing() {
    let rendered = render(
        r#"<meta name="author" content="  "><meta name="dcterms.created" content="yesterday"><p>Text</p>"#,
    );

    let core = rendered.part("docProps/core.xml");
    for element in [
        "dc:creator",
        "cp:lastModifiedBy",
        "dc:description",
        "cp:keywords",
        "dc:subject",
        "dcterms:created",
        "dcterms:modified",
    ] {
        assert!(!core.contains(element), "{element}: {core}");
    }
    assert!(rendered.has_diagnostic("meta.date"));
}

#[test]
fn single_orphans_or_widows_turn_widow_control_off() {
    for style in ["orphans:1", "widows:1"] {
        let rendered = render(&format!(r#"<p style="{style}">A</p>"#));
        assert!(
            rendered.body().contains(r#"<w:widowControl w:val="0"/>"#),
            "{style}"
        );
    }
}

#[test]
fn larger_orphans_and_widows_keep_words_widow_control() {
    let rendered = render(r#"<body style="orphans:4;widows:3"><p>A</p><p>B</p></body>"#);

    assert!(!rendered.body().contains("widowControl"));
    assert_eq!(
        rendered
            .diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.code == "text.widows")
            .count(),
        1
    );
}

#[test]
fn a_document_without_line_control_writes_none() {
    let rendered = render("<p>A</p>");

    for element in ["widowControl", "suppressAutoHyphens", "softHyphen"] {
        assert!(!rendered.body().contains(element), "{element}");
    }
    assert!(
        !rendered
            .part("word/settings.xml")
            .contains("autoHyphenation")
    );
}

#[test]
fn automatic_hyphenation_is_a_document_setting_that_paragraphs_opt_out_of() {
    let rendered = render(
        r#"<body style="hyphens:auto"><p>Yes</p><p style="hyphens:none">No</p><p style="hyphens:manual">Neither</p></body>"#,
    );

    assert!(
        rendered
            .part("word/settings.xml")
            .contains("<w:autoHyphenation/>")
    );
    assert_eq!(count(rendered.body(), "<w:suppressAutoHyphens/>"), 2);
}

#[test]
fn hyphenating_one_element_suppresses_it_elsewhere() {
    let rendered = render(r#"<p>No</p><p style="hyphens:auto">Yes</p><p>No</p>"#);

    assert!(
        rendered
            .part("word/settings.xml")
            .contains("<w:autoHyphenation/>")
    );
    assert_eq!(count(rendered.body(), "<w:suppressAutoHyphens/>"), 2);
}

#[test]
fn soft_hyphens_become_optional_hyphens() {
    let rendered = render(r#"<p style="text-transform:capitalize">hy&shy;phen&shy;ation</p>"#);

    let body = rendered.body();
    assert!(
        body.contains(
            r#"<w:t xml:space="preserve">Hy</w:t><w:softHyphen/><w:t xml:space="preserve">phen</w:t><w:softHyphen/><w:t xml:space="preserve">ation</w:t>"#
        ),
        "{body}"
    );
}

#[test]
fn target_counter_of_the_page_is_a_pageref_field_word_updates_on_open() {
    let rendered = render(
        r##"<style>a::after { content: " (page " target-counter(attr(href), page) ")" }</style>
        <p><a href="#part">Part</a></p><h2 id="part">Part</h2>"##,
    );

    let body = rendered.body();
    assert!(body.contains(r"> PAGEREF part \h </w:instrText>"), "{body}");
    assert!(body.contains("(page "), "{body}");
    assert!(
        rendered
            .part("word/settings.xml")
            .contains(r#"<w:updateFields w:val="true"/>"#)
    );
    // The bookmark surrounds the heading's text.
    let start = body
        .find(r#"<w:bookmarkStart w:id="1" w:name="part"/>"#)
        .expect("start");
    let end = body.find(r#"<w:bookmarkEnd w:id="1"/>"#).expect("end");
    assert!(body[start..end].contains(">Part</w:t>"), "{body}");
}

#[test]
fn documents_without_page_references_do_not_ask_to_update_fields() {
    let rendered = render(
        r##"<style>a::before { content: "see " target-text(attr(href)) ": " }</style>
        <p><a href="#part">here</a></p><h2 id="part">The   second
        part</h2>"##,
    );

    let body = rendered.body();
    assert!(body.contains(r"> REF part \h </w:instrText>"), "{body}");
    assert!(body.contains(">The second part</w:t>"), "{body}");
    assert!(!rendered.part("word/settings.xml").contains("updateFields"));
}

#[test]
fn a_ref_bookmark_starts_after_generated_text_before_it() {
    let rendered = render(
        r##"<style>h2::before { content: "No. " } a::after { content: target-text(attr(href), before) }</style>
        <p><a href="#part">x</a></p><h2 id="part">Title</h2>"##,
    );

    let body = rendered.body();
    let start = body.find("<w:bookmarkStart").expect("start");
    assert!(body[..start].contains(">No. </w:t>"), "{body}");
    assert!(body[start..].contains(">Title</w:t>"), "{body}");
    assert_eq!(count(body, ">No. </w:t>"), 2, "{body}");
}

#[test]
fn other_counters_and_pseudo_text_of_a_target_are_written_as_text() {
    let rendered = render(
        r##"<style>
          h2 { counter-increment: section }
          h2::before { content: counter(section, upper-roman) ". " }
          a::after { content: " [" target-counter(attr(href), section, upper-roman) "|" target-text(attr(href), first-letter) "]" }
        </style>
        <p><a href="#two">x</a></p><h2>One</h2><h2 id="two">Two</h2>"##,
    );

    let body = rendered.body();
    assert!(body.contains(" ["), "{body}");
    assert!(body.contains(">II</w:t>"), "{body}");
    assert!(body.contains(">T</w:t>"), "{body}");
    assert!(!body.contains("instrText"), "{body}");
}

#[test]
fn leaders_become_right_tabs_at_the_edge_of_the_box() {
    for (leader, attribute) in [
        ("dotted", r#" w:leader="dot""#),
        ("solid", r#" w:leader="underscore""#),
        ("space", ""),
        ("'~'", r#" w:leader="dot""#),
    ] {
        let rendered = render(&format!(
            r##"<style>@page {{ size: A4; margin: 20mm }} body {{ margin: 0 }} a::after {{ content: leader({leader}) "end" }}</style><p><a href="#x">x</a></p>"##
        ));

        let body = rendered.body();
        // 210 mm less two margins of 20 mm.
        assert!(
            body.contains(&format!(
                r#"<w:tab w:val="right"{attribute} w:pos="9638"/>"#
            )),
            "{leader}: {body}"
        );
        assert!(body.contains("<w:tab/>"), "{body}");
        assert_eq!(rendered.has_diagnostic("content.leader"), leader == "'~'");
    }
}

#[test]
fn a_reference_to_a_missing_target_keeps_the_text_without_a_field() {
    let rendered = render(
        r##"<style>a::after { content: " p. " target-counter(attr(href), page) }</style>
        <p><a href="#gone">x</a> <a href="#hidden">y</a></p><p id="hidden" style="display:none">z</p>"##,
    );

    let body = rendered.body();
    assert!(body.contains(" p. "), "{body}");
    assert!(!body.contains("instrText"), "{body}");
    assert!(rendered.has_diagnostic("content.target"));
}

#[test]
fn bookmark_names_are_valid_and_unique() {
    let long = "a".repeat(60);
    let rendered = render(&format!(
        r##"<p><a href="#a-b">1</a><a href="#a_b">2</a><a href="#A_B">3</a><a href="#{long}">4</a></p>
        <p id="a-b">1</p><p id="a_b">2</p><p id="A_B">3</p><p id="{long}">4</p><p id="a-b">again</p>"##
    ));

    let body = rendered.body();
    for name in ["a_b", "a_b_2", "A_B_3", &long[..40]] {
        assert!(
            body.contains(&format!(r#"w:name="{name}""#)),
            "{name}: {body}"
        );
        assert!(
            body.contains(&format!(r#"w:anchor="{name}""#)),
            "{name}: {body}"
        );
    }
    assert_eq!(count(body, "<w:bookmarkStart"), 4);
}

#[test]
fn targets_in_tables_rows_cells_and_inline_elements_get_bookmarks() {
    let rendered = render(
        r##"<p><a href="#t">t</a><a href="#r">r</a><a href="#c">c</a><a href="#s">s</a><a href="#e">e</a><a href="#f">f</a></p>
        <table id="t"><tr><td>1</td></tr><tr id="r"><td id="c">2</td></tr></table>
        <p>before <span id="s">inside</span> after<a id="e"></a></p>
        <div style="display:flex"><div id="f"><p>item</p></div><div><p>other</p></div></div>"##,
    );

    let body = rendered.body();
    for name in ["t", "r", "c", "s", "e", "f"] {
        assert!(
            body.contains(&format!(r#"w:name="{name}""#)),
            "{name}: {body}"
        );
    }
    let start = body.find(r#"w:name="s"/>"#).expect("start");
    let end = start + body[start..].find("<w:bookmarkEnd").expect("end");
    assert!(body[start..end].contains(">inside</w:t>"), "{body}");
    assert!(!body[start..end].contains("after"), "{body}");
}

const CONTENTS: &str = r##"<style>.toc a::after { content: leader(dotted) target-counter(attr(href), page) }
.toc ol { list-style: none }</style>"##;

#[test]
fn a_doc_toc_container_becomes_a_toc_field_around_its_entries() {
    let rendered = render(&format!(
        r##"{CONTENTS}<nav role="doc-toc" class="toc"><h2>Contents</h2><ol>
        <li><a href="#summary">Summary</a></li>
        <li><a href="#incidents">Incidents</a><ol><li><a href="#dns">DNS</a></li></ol></li>
        </ol></nav><p>After</p>
        <h1 id="summary">Summary</h1><h1 id="incidents">Incidents</h1><h2 id="dns">DNS</h2>"##
    ));

    let body = rendered.body();
    assert!(
        body.contains(r#"> TOC \o &quot;1-2&quot; \h \z \u </w:instrText>"#),
        "{body}"
    );
    assert_eq!(count(body, r#"<w:pStyle w:val="TOC1"/>"#), 2, "{body}");
    assert_eq!(count(body, r#"<w:pStyle w:val="TOC2"/>"#), 1, "{body}");
    assert_eq!(count(body, "PAGEREF"), 3, "{body}");
    for name in ["summary", "incidents", "dns"] {
        assert!(body.contains(&format!(r#"<w:hyperlink w:anchor="{name}">"#)));
        assert!(body.contains(&format!(r#"w:name="{name}""#)));
    }
    // The title stays outside the field, and the text after it too.
    let field = body.find("TOC \\o").expect("field");
    assert!(body[..field].contains(">Contents</w:t>"), "{body}");
    let end = body.rfind(r#"<w:pStyle w:val="TOC1"/>"#).expect("entry");
    assert!(body[end..].contains(">After</w:t>"), "{body}");
    let styles = rendered.part("word/styles.xml");
    assert!(styles.contains(r#"<w:name w:val="toc 2"/>"#), "{styles}");
    assert!(!styles.contains(r#"w:styleId="TOC3""#), "{styles}");
}

#[test]
fn an_empty_doc_toc_is_a_field_with_a_placeholder() {
    let rendered = render(r#"<nav role="doc-toc"></nav><h1>Later</h1>"#);

    let body = rendered.body();
    assert!(body.contains(r#"TOC \o &quot;1-3&quot;"#), "{body}");
    assert!(body.contains("Update the table of contents to fill it"));
    assert!(rendered.part("word/settings.xml").contains("updateFields"));
}

#[test]
fn a_toc_in_a_decorated_box_is_found_inside_it() {
    let rendered = render(
        r##"<nav role="doc-toc" style="border:1px solid;padding:60px"><p><a href="#a">A</a></p></nav><p id="a">A</p>"##,
    );

    let body = rendered.body();
    assert!(body.contains("<w:tbl>"), "{body}");
    assert!(body.contains(r#"TOC \o &quot;1-3&quot;"#), "{body}");
    assert!(body.contains(r#"<w:pStyle w:val="TOC1"/>"#), "{body}");
}

#[test]
fn a_toc_laid_out_as_a_table_stays_a_list_of_links() {
    let rendered = render(
        r##"<nav role="doc-toc"><div style="display:grid;grid-template-columns:1fr 1fr"><div><p><a href="#a">A</a></p></div><div><p><a href="#a">B</a></p></div></div><p><a href="#a">C</a></p></nav><p id="a">A</p>"##,
    );

    assert!(!rendered.body().contains("TOC \\o"));
    assert!(rendered.has_diagnostic("toc.layout"));
}

#[test]
fn a_string_set_by_headings_becomes_a_styleref_field() {
    let rendered = render(
        r#"<style>h2 { string-set: chapter content() }
        @page { @top-left { content: string(chapter) } @top-right { content: string(chapter, last) } }</style>
        <h2>First</h2><p>Text</p><h2>Second</h2>"#,
    );

    let header = rendered.part("word/header1.xml");
    assert!(
        header.contains(r#"> STYLEREF &quot;heading 2&quot; </w:instrText>"#),
        "{header}"
    );
    assert!(
        header.contains(r#"> STYLEREF &quot;heading 2&quot; \l </w:instrText>"#),
        "{header}"
    );
    assert_eq!(count(header, ">Second</w:t>"), 2, "{header}");
    assert!(!rendered.has_diagnostic("page.string"));
}

#[test]
fn other_strings_show_their_first_value() {
    for style in [
        "p, h2 { string-set: chapter content() }",
        "h2 { counter-increment: c; string-set: chapter counter(c) '. ' content() }",
        "h2, h3 { string-set: chapter content() }",
    ] {
        let rendered = render(&format!(
            r#"<style>{style} @page {{ @top-center {{ content: string(chapter) }} }}</style>
            <h2>First</h2><h3>Second</h3><p>Third</p>"#
        ));

        let header = rendered.part("word/header1.xml");
        assert!(!header.contains("STYLEREF"), "{style}: {header}");
        assert!(header.contains("First"), "{style}: {header}");
        assert!(rendered.has_diagnostic("page.string"), "{style}");
    }
}

#[test]
fn a_string_nothing_sets_is_empty() {
    let rendered =
        render(r#"<style>@page { @top-center { content: string(chapter) } }</style><p>Text</p>"#);

    assert!(!rendered.parts.contains_key("word/header1.xml"));
}

#[test]
fn boxes_with_more_margin_than_room_never_get_a_negative_width() {
    // `render` rejects a negative column width.
    let rendered = render(
        r#"<div style="width:40px"><div style="margin-left:80px;border:1px solid;padding:60px"><p>A</p><p>B</p></div></div>
        <style>@page { @top-left { content: "a"; width: 900mm } @top-right { content: "b" } }</style>"#,
    );

    assert!(rendered.body().contains("<w:tbl>"));
}
