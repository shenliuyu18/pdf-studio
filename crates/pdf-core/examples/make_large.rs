// Generates a larger sample (60 pages) for lazy-render testing.
// cargo run -p pdf-core --example make_large
use lopdf::{dictionary, Document, Object};

fn main() {
    std::fs::create_dir_all("samples").ok();
    let mut doc = Document::with_version("1.7");
    let pages_id = doc.new_object_id();
    let font = doc.add_object(dictionary! { "Type"=>"Font","Subtype"=>"Type1","BaseFont"=>"Helvetica" });
    let mut kids = Vec::new();
    for i in 1..=60u32 {
        let content = format!(
            "BT /F1 22 Tf 72 720 Td (Large Doc - Page {i}) Tj ET\nBT /F1 12 Tf 72 690 Td (Line one of page {i}) Tj 0 -18 Td (Line two searchable token{i}) Tj 0 -18 Td (Private Box note {i}) Tj ET"
        );
        let cid = doc.add_object(lopdf::Stream::new(dictionary! {}, content.into_bytes()));
        let pid = doc.add_object(dictionary! {
            "Type"=>"Page","Parent"=>Object::Reference(pages_id),
            "MediaBox"=>vec![0.into(),0.into(),612.into(),792.into()],
            "Resources"=>dictionary!{"Font"=>dictionary!{"F1"=>Object::Reference(font)}},
            "Contents"=>Object::Reference(cid),
        });
        kids.push(Object::Reference(pid));
    }
    let pages = dictionary! { "Type"=>"Pages","Kids"=>kids,"Count"=>60 };
    doc.objects.insert(pages_id, Object::Dictionary(pages));
    let cat = doc.add_object(dictionary! { "Type"=>"Catalog","Pages"=>Object::Reference(pages_id) });
    doc.trailer.set("Root", Object::Reference(cat));
    let bytes = pdf_core::save_to_bytes(&doc).unwrap();
    std::fs::write("samples/large.pdf", &bytes).unwrap();
    println!("Wrote samples/large.pdf ({} bytes, 60 pages)", bytes.len());
}
