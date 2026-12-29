use lopdf::{dictionary, Document, Object, Stream};
use pdf_core::annot_v2::{self, NewAnnotSpec};
use pdf_core::outline_v2;

fn main() {
    let out_path = std::env::args().nth(1).expect("usage: make_m3_fixture <out.pdf>");
    let mut doc = Document::with_version("1.7");
    let pages_id = doc.new_object_id();
    let mut kids = Vec::new();
    for i in 1..=3 {
        let ops = format!("BT /F1 14 Tf 72 735 Td (PDF Studio Review Fixture Page {i}) Tj ET");
        let sid = doc.add_object(Stream::new(dictionary! {}, ops.into_bytes()));
        let pid = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => Object::Reference(pages_id),
            "MediaBox" => vec![Object::from(0), Object::from(0), Object::from(595), Object::from(842)],
            "Resources" => dictionary! {},
            "Contents" => Object::Reference(sid),
        });
        kids.push(Object::from(pid));
    }
    doc.objects.insert(pages_id, Object::Dictionary(dictionary! {
        "Type" => "Pages", "Kids" => kids, "Count" => 3,
    }));
    let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", cat);

    let hl = annot_v2::add_pdf_annot(&mut doc, &NewAnnotSpec {
        page: 1, kind: "highlight".into(), rect: [72.0, 680.0, 180.0, 22.0],
        color: [1.0, 0.8, 0.05], opacity: 0.45, text: "黄色高亮批注".into(), title: "审阅人甲".into(),
        ..Default::default()
    }).unwrap();
    annot_v2::add_pdf_annot(&mut doc, &NewAnnotSpec {
        page: 1, kind: "rect".into(), rect: [80.0, 580.0, 160.0, 50.0],
        color: [0.1, 0.35, 0.85], line_width: 2.5, text: "蓝色方框标记".into(), title: "审阅人甲".into(),
        ..Default::default()
    }).unwrap();
    annot_v2::add_pdf_annot(&mut doc, &NewAnnotSpec {
        page: 1, kind: "freetext".into(), rect: [80.0, 510.0, 260.0, 26.0], font_size: 14.0,
        color: [0.85, 0.1, 0.1], text: "中文自由文本批注内容".into(), title: "审阅人乙".into(),
        ..Default::default()
    }).unwrap();
    let note = annot_v2::add_pdf_annot(&mut doc, &NewAnnotSpec {
        page: 1, kind: "note".into(), rect: [320.0, 670.0, 24.0, 24.0], color: [1.0, 0.78, 0.15], opacity: 1.0,
        text: "请核对一下页边距设置".into(), title: "审阅人乙".into(), ..Default::default()
    }).unwrap();
    let _ = hl;
    let rid = annot_v2::add_annot_reply(&mut doc, &note, "已核对，边距正常。".to_string().as_str(), "审阅人甲").unwrap();
    annot_v2::update_pdf_annot(&mut doc, &rid, &annot_v2::UpdateAnnotPatch { state: Some("已解决".into()), ..Default::default() }).unwrap();

    outline_v2::outline_add(&mut doc, "第一章 项目背景".to_string().as_str(), 1, None).unwrap();
    outline_v2::outline_add(&mut doc, "第二章 实施计划".to_string().as_str(), 3, None).unwrap();
    let tree = outline_v2::get_outline(&doc);
    outline_v2::outline_add(&mut doc, "1.1 研究目标".to_string().as_str(), 2, Some(&tree[0].id)).unwrap();

    doc.save(&out_path).unwrap();
    println!("M3 fixture saved to {} (annots={})", out_path, annot_v2::list_pdf_annots(&doc).len());
}
