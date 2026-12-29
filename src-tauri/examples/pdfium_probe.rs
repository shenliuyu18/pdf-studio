use pdfium_render::prelude::*;

fn main() -> Result<(), String> {
    let candidates = ["src-tauri/pdfium/bin/pdfium.dll", "target/debug/pdfium.dll", "pdfium.dll"];
    let path = candidates.iter().find(|p| std::path::Path::new(p).exists()).ok_or("no dll found")?;
    println!("dll path = {path}");
    let bindings = Pdfium::bind_to_library(path).map_err(|e| format!("bind err: {e}"))?;
    println!("bind OK");
    let pdf = Pdfium::new(bindings);
    let bytes = std::fs::read("samples/sample.pdf").map_err(|e| e.to_string())?;
    let doc = pdf.load_pdf_from_byte_slice(&bytes, None).map_err(|e| format!("load err: {e}"))?;
    let pages = doc.pages();
    println!("pages = {}", pages.len());
    let page = pages.get(0).map_err(|e| format!("page err: {e}"))?;
    let cfg = PdfRenderConfig::new().set_target_width(600).set_target_height(800);
    let bmp = page.render_with_config(&cfg).map_err(|e| format!("render err: {e}"))?;
    let img = bmp.as_image();
    println!("rendered {}x{}", img.width(), img.height());
    match page.text() {
        Ok(t) => {
            let all = t.all();
            let head: String = all.chars().take(40).collect();
            println!("text = {:?}", head);
        }
        Err(e) => println!("text err: {e}"),
    }
    Ok(())
}
