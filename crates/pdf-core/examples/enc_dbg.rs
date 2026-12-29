use lopdf::{dictionary, Document, Object};
use pdf_core::EncryptOptions;

fn build() -> Document {
    let mut doc = Document::with_version("1.7");
    let pages_id = doc.new_object_id();
    let content_id = doc.add_object(lopdf::Stream::new(dictionary! {}, b"BT /F1 12 Tf 72 700 Td (secret) Tj ET".to_vec()));
    let font_id = doc.add_object(dictionary! { "Type"=>"Font","Subtype"=>"Type1","BaseFont"=>"Helvetica" });
    let page_id = doc.add_object(dictionary! {
        "Type"=>"Page","Parent"=>Object::Reference(pages_id),
        "MediaBox"=>vec![0.into(),0.into(),612.into(),792.into()],
        "Resources"=>dictionary!{ "Font"=>dictionary!{ "F1"=>Object::Reference(font_id) } },
        "Contents"=>Object::Reference(content_id),
    });
    let pages = dictionary!{ "Type"=>"Pages","Kids"=>vec![Object::Reference(page_id)],"Count"=>1 };
    doc.objects.insert(pages_id, Object::Dictionary(pages));
    let cat = doc.add_object(dictionary!{ "Type"=>"Catalog","Pages"=>Object::Reference(pages_id) });
    doc.trailer.set("Root", Object::Reference(cat));
    doc
}

fn main() {
    let mut doc = build();
    println!("before: pages={} encrypted={}", doc.get_pages().len(), doc.is_encrypted());
    let opts = EncryptOptions { owner_password: "owner".into(), user_password: "user".into(), ..Default::default() };
    pdf_core::encrypt(&mut doc, &opts).unwrap();
    println!("after encrypt(): pages={} is_enc={} was_enc={}", doc.get_pages().len(), doc.is_encrypted(), doc.was_encrypted());

    // in-memory decrypt check
    let mut mem = doc.clone();
    match mem.decrypt("user") { Ok(_) => println!("inmem decrypt ok pages={}", mem.get_pages().len()), Err(e)=>println!("inmem decrypt ERR {e}") }

    let bytes = pdf_core::save_to_bytes(&doc).unwrap();
    println!("saved {} bytes", bytes.len());
    let tail = String::from_utf8_lossy(&bytes[bytes.len().saturating_sub(220)..]);
    println!("--- tail ---\n{tail}\n-----------");
    let mut loaded = Document::load_mem(&bytes).unwrap();
    println!("loaded: pages={} is_enc={} was_enc={}", loaded.get_pages().len(), loaded.is_encrypted(), loaded.was_encrypted());
    match loaded.decrypt("user") {
        Ok(_) => println!("file decrypt ok pages={}", loaded.get_pages().len()),
        Err(e) => println!("file decrypt ERR {e}"),
    }
    println!("catalog ok={}", loaded.catalog().is_ok());

    // save a real encrypted file for independent (pdf.js) verification
    let mut d2 = build();
    pdf_core::encrypt(&mut d2, &opts).unwrap();
    let out = std::env::current_dir().unwrap().join("enc_test.pdf");
    d2.save(&out).unwrap();
    println!("wrote {}", out.display());
}
