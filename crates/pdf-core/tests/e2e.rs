// End-to-end test of the Rust PDF engine: build -> edit -> annotate -> save -> reload.
use lopdf::{dictionary, Document, Object};
use pdf_core::annotate::{AnnKind, Annotation};

fn build_doc(pages: usize) -> Document {
    let mut doc = Document::with_version("1.7");
    let pages_id = doc.new_object_id();
    let mut kids = Vec::new();
    for i in 0..pages {
        let font_id = doc.add_object(dictionary! {
            "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica",
        });
        let text = format!(
            "BT /F1 24 Tf 72 700 Td (Hello page number {}) Tj ET",
            i + 1
        );
        let content_id = doc.add_object(lopdf::Stream::new(
            dictionary! {},
            text.into_bytes(),
        ));
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => Object::Reference(pages_id),
            "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
            "Resources" => dictionary! { "Font" => dictionary! { "F1" => Object::Reference(font_id) } },
            "Contents" => Object::Reference(content_id),
        });
        kids.push(Object::Reference(page_id));
    }
    let pages_dict = dictionary! { "Type"=>"Pages","Kids"=>kids,"Count"=>pages as i64 };
    doc.objects.insert(pages_id, Object::Dictionary(pages_dict));
    let catalog = doc.add_object(dictionary! { "Type"=>"Catalog","Pages"=>Object::Reference(pages_id) });
    doc.trailer.set("Root", Object::Reference(catalog));
    doc
}

#[test]
fn full_pipeline() {
    // 1. build a 3 page document and persist it
    let mut doc = build_doc(3);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("in.pdf");
    doc.save(&path).unwrap();

    // 2. load from disk
    let mut doc = pdf_core::load(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(pdf_core::info(&doc).page_count, 3);

    // 3. structural edits: rotate p2, delete p1, reorder -> 2 pages
    pdf_core::rotate_pages(&mut doc, &[2], 90).unwrap();
    pdf_core::delete_pages(&mut doc, &[1]).unwrap();
    assert_eq!(doc.get_pages().len(), 2);
    pdf_core::reorder_pages(&mut doc, &[2, 1]).unwrap();

    // 4. annotate the first page
    let annots = vec![
        Annotation {
            page: 1,
            kind: AnnKind::Highlight,
            color: [1.0, 0.9, 0.2],
            opacity: 0.35,
            line_width: 2.0,
            rect: Some([72.0, 700.0, 200.0, 30.0]),
            line: None,
            points: None,
            text: None,
            pos: None,
            font_size: 12.0,
        },
        Annotation {
            page: 1,
            kind: AnnKind::Ink,
            color: [0.0, 0.0, 1.0],
            opacity: 0.9,
            line_width: 2.0,
            rect: None,
            line: None,
            points: Some(vec![[100.0, 100.0], [150.0, 180.0], [210.0, 120.0]]),
            text: None,
            pos: None,
            font_size: 12.0,
        },
        Annotation {
            page: 2,
            kind: AnnKind::Text,
            color: [0.0, 0.0, 0.0],
            opacity: 1.0,
            line_width: 1.0,
            rect: None,
            line: None,
            points: None,
            text: Some("a note (with parens)".into()),
            pos: Some([80.0, 600.0]),
            font_size: 14.0,
        },
    ];
    pdf_core::annotate::apply_annotations(&mut doc, &annots).unwrap();
    pdf_core::set_metadata(&mut doc, "Test Title", "Author X", "Subject Y", "k1,k2").unwrap();

    // 5. save + reload
    let out = pdf_core::save_to_bytes(&doc).unwrap();
    let reloaded = pdf_core::load(&out).unwrap();

    // 6. verify
    let info = pdf_core::info(&reloaded);
    assert_eq!(info.page_count, 2);
    assert_eq!(info.title, "Test Title");
    assert_eq!(info.author, "Author X");

    let text = pdf_core::extract_text(&reloaded);
    assert_eq!(text.len(), 2);
    assert!(
        text.iter().any(|t| t.contains("Hello page number")),
        "expected extracted text, got: {text:?}"
    );
}
