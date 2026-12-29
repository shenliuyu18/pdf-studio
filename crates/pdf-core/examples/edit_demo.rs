// Verify true text editing on the real sample file.
// Usage: cargo run -p pdf-core --example edit_demo
use pdf_core::textedit;

fn main() {
    let bytes = std::fs::read("samples/sample.pdf").expect("samples/sample.pdf");
    let mut doc = pdf_core::load(&bytes).unwrap();
    let runs = textedit::analyze_text_runs(&doc, 1).unwrap();
    println!("page1 runs: {}", runs.len());
    for r in runs.iter().take(8) {
        println!("  [{}] ({:.0},{:.0}) size={:.0} font={} text={:?}", r.index, r.x, r.y, r.size, r.font, r.text);
    }
    // find a body line to edit
    let target = runs.iter().find(|r| r.text.contains("This is a sample")).map(|r| r.index);
    let idx = target.unwrap_or(1);
    let old = runs[idx].text.clone();
    textedit::edit_text_run(&mut doc, 1, idx, "EDITED BY PDF STUDIO").unwrap();
    let out = pdf_core::save_to_bytes(&doc).unwrap();
    let reloaded = pdf_core::load(&out).unwrap();
    let text = pdf_core::extract_text(&reloaded)[0].clone();
    println!("\nedited run [{idx}] old={old:?}");
    println!("contains new text: {}", text.contains("EDITED BY PDF STUDIO"));
    println!("old still present: {}", text.contains(&old));
    assert!(text.contains("EDITED BY PDF STUDIO"), "new text missing");
    assert!(!text.contains(&old), "old text still present -> not real edit");
    println!("OK: original text was replaced in the content stream.");
}
