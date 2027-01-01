use lopdf::Document;

#[derive(Debug, Clone, Copy)]
pub struct LatexExportOptions {
    pub use_ctex: bool,
    pub include_page_comments: bool,
}

impl Default for LatexExportOptions {
    fn default() -> Self {
        Self { use_ctex: false, include_page_comments: true }
    }
}

fn is_cjk_char(c: char) -> bool {
    let u = c as u32;
    (0x2E80..=0x9FFF).contains(&u) || (0xF900..=0xFAFF).contains(&u) || (0x3000..=0x303F).contains(&u)
}

fn math_symbol_macro(ch: char) -> Option<&'static str> {
    Some(match ch {
        'α' => "\\alpha", 'β' => "\\beta", 'γ' => "\\gamma", 'δ' => "\\delta",
        'ε' => "\\varepsilon", 'ζ' => "\\zeta", 'η' => "\\eta", 'θ' => "\\theta",
        'ι' => "\\iota", 'κ' => "\\kappa", 'λ' => "\\lambda", 'μ' => "\\mu",
        'ν' => "\\nu", 'ξ' => "\\xi", 'π' => "\\pi", 'ρ' => "\\rho",
        'σ' => "\\sigma", 'τ' => "\\tau", 'υ' => "\\upsilon", 'φ' => "\\varphi",
        'χ' => "\\chi", 'ψ' => "\\psi", 'ω' => "\\omega",
        'Γ' => "\\Gamma", 'Δ' => "\\Delta", 'Θ' => "\\Theta", 'Λ' => "\\Lambda",
        'Ξ' => "\\Xi", 'Π' => "\\Pi", 'Σ' => "\\Sigma", 'Φ' => "\\Phi",
        'Ψ' => "\\Psi", 'Ω' => "\\Omega",
        '≤' => "\\le", '≥' => "\\ge", '≠' => "\\ne", '±' => "\\pm",
        '×' => "\\times", '÷' => "\\div", '∞' => "\\infty", '∑' => "\\sum",
        '∏' => "\\prod", '∫' => "\\int", '∈' => "\\in", '≈' => "\\approx",
        '→' => "\\to",
        _ => return None,
    })
}

pub fn latex_escape(input: &str) -> String {
    let normalized = input.replace("\r\n", " ").replace(['\n', '\r'], " ");
    let mut out = String::with_capacity(normalized.len() + 16);
    for ch in normalized.chars() {
        if let Some(m) = math_symbol_macro(ch) {
            out.push_str("$");
            out.push_str(m);
            out.push('$');
            continue;
        }
        match ch {
            '\\' => out.push_str("\\textbackslash{}"),
            '&' => out.push_str("\\&"),
            '%' => out.push_str("\\%"),
            '$' => out.push_str("\\$"),
            '#' => out.push_str("\\#"),
            '_' => out.push_str("\\_"),
            '{' => out.push_str("\\{"),
            '}' => out.push_str("\\}"),
            '~' => out.push_str("\\textasciitilde{}"),
            '^' => out.push_str("\\textasciicircum{}"),
            '\u{00A0}' => out.push(' '),
            '\t' => out.push(' '),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

pub fn export_to_latex(doc: &Document, opts: &LatexExportOptions) -> String {
    let blocks = crate::pro_align::build_reflow_blocks(doc);
    let title_raw = crate::info(doc).title;
    let has_cjk = blocks.iter().any(|b| b.text.chars().any(is_cjk_char)) || title_raw.chars().any(is_cjk_char);
    let use_ctex = opts.use_ctex || has_cjk;
    let mut out = String::new();
    if use_ctex {
        out.push_str("\\documentclass[UTF8]{ctexart}\n");
    } else {
        out.push_str("\\documentclass{article}\n");
    }
    out.push_str("\\usepackage{amsmath,amssymb}\n");
    out.push_str("\\usepackage[margin=2.5cm]{geometry}\n");
    if !title_raw.trim().is_empty() {
        out.push_str(&format!("\\title{{{}}}\n", latex_escape(title_raw.trim())));
        out.push_str("\\author{}\n\\date{}\n");
    }
    out.push_str("\\begin{document}\n");
    if !title_raw.trim().is_empty() {
        out.push_str("\\maketitle\n\n");
    }

    let mut last_page = 0u32;
    let mut wrote_any = false;
    for b in &blocks {
        let text = b.text.trim();
        if text.is_empty() {
            continue;
        }
        if opts.include_page_comments && b.page != last_page {
            out.push_str(&format!("% ----- Page {} -----\n", b.page));
            last_page = b.page;
        }
        if b.kind == "heading" {
            let cmd = match b.level {
                0 | 1 => "section",
                2 => "subsection",
                _ => "subsubsection",
            };
            out.push_str(&format!("\\{cmd}{{{}}}\n\n", latex_escape(text)));
        } else {
            out.push_str(&format!("{}\n\n", latex_escape(text)));
        }
        wrote_any = true;
    }
    if !wrote_any {
        out.push_str("% (No extractable text runs found in the source PDF)\n\n");
    }
    out.push_str("\\end{document}\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::{dictionary, Object, Stream};

    fn make_doc_with_text(body: &str) -> Document {
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let font_id = doc.add_object(dictionary! {
            "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica",
        });
        let stream = Stream::new(dictionary! {}, body.as_bytes().to_vec());
        let cid = doc.add_object(stream);
        let pid = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => Object::Reference(pages_id),
            "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
            "Resources" => dictionary! { "Font" => dictionary! { "F1" => Object::Reference(font_id) } },
            "Contents" => Object::Reference(cid),
        });
        doc.objects.insert(pages_id, Object::Dictionary(dictionary! {
            "Type" => "Pages", "Kids" => vec![Object::Reference(pid)], "Count" => 1,
        }));
        let catalog_id = doc.add_object(dictionary! {
            "Type" => "Catalog", "Pages" => Object::Reference(pages_id),
        });
        doc.trailer.set("Root", Object::Reference(catalog_id));
        doc
    }

    #[test]
    fn escapes_all_latex_special_characters() {
        let src = r"50% & $x_1$ #tag {a} ~ ^ \cmd";
        let got = latex_escape(src);
        assert_eq!(
            got,
            r"50\% \& \$x\_1\$ \#tag \{a\} \textasciitilde{} \textasciicircum{} \textbackslash{}cmd"
        );
    }

    #[test]
    fn exports_body_text_and_special_chars_to_valid_tex_structure() {
        let doc = make_doc_with_text("BT /F1 12 Tf 72 700 Td (Revenue 50% & profit) Tj ET");
        let tex = export_to_latex(&doc, &LatexExportOptions { use_ctex: false, include_page_comments: true });
        assert!(tex.starts_with("\\documentclass{article}"));
        assert!(tex.contains("Revenue 50\\% \\& profit"), "tex body: {tex}");
        assert!(tex.contains("% ----- Page 1 -----"));
        assert!(tex.trim_end().ends_with("\\end{document}"));
    }

    #[test]
    fn vector_xobject_multiple_inserts_use_distinct_objects_and_resources() {
        let mut doc = make_doc_with_text("BT /F1 12 Tf 72 700 Td (Base) Tj ET");
        let content_a = b"0 0 m 100 0 l 100 40 l 0 40 l h f";
        let content_b = b"10 10 m 80 10 l 80 30 l 10 30 l h f";
        crate::pro::add_vector_form_xobject(&mut doc, 1, [50.0, 60.0, 100.0, 40.0], content_a).unwrap();
        crate::pro::add_vector_form_xobject(&mut doc, 1, [200.0, 200.0, 100.0, 40.0], content_b).unwrap();
        let pages = doc.get_pages();
        let pid = *pages.get(&1).unwrap();
        let page_dict = doc.get_object(pid).unwrap().as_dict().unwrap();
        let res = page_dict.get(b"Resources").unwrap().as_dict().unwrap();
        let xo = res.get(b"XObject").unwrap().as_dict().unwrap();
        assert!(xo.get(b"LxForm1").is_ok() && xo.get(b"LxForm2").is_ok());
        let id1 = xo.get(b"LxForm1").unwrap().as_reference().unwrap();
        let id2 = xo.get(b"LxForm2").unwrap().as_reference().unwrap();
        assert_ne!(id1, id2);
        // Saved bytes must round-trip and render cleanly via pdfium downstream.
        let saved = crate::save_to_bytes(&doc).unwrap();
        let reloaded = crate::load(&saved).unwrap();
        assert_eq!(reloaded.get_pages().len(), 1);
    }
}
