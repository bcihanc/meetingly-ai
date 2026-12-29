//! "2 / 5" at the foot of each page. WebKit prints no text into the margins of a page, so it is put there afterwards.

use lopdf::{dictionary, Dictionary, Document, Object, ObjectId, Stream};

/// In points, from the lower edge.
const HEIGHT: f32 = 28.0;
const SIZE: f32 = 8.5;
const FONT: &str = "MeetinglyPageNumber";

/// The same document with a number on every page. One page needs none. A document that is not as expected stays as it is:
/// the numbers are not worth losing it.
pub fn numbered(pdf: Vec<u8>) -> Vec<u8> {
    let Ok(mut document) = Document::load_mem(&pdf) else {
        crate::warn!("pdf", "no page numbers: the document cannot be read");
        return pdf;
    };
    let pages = document.get_pages();
    if pages.len() < 2 {
        return pdf;
    }
    // One of the fonts that every program for PDFs has.
    let font = document.add_object(dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica", "Encoding" => "WinAnsiEncoding" });
    let of = pages.len();
    let mut out = vec![];
    let all = pages.into_iter().try_for_each(|(n, page)| number(&mut document, page, font, &format!("{n} / {of}")));
    if all.is_none() || document.save_to(&mut out).is_err() {
        crate::warn!("pdf", "no page numbers: a page is not as expected");
        return pdf;
    }
    out
}

fn number(document: &mut Document, page: ObjectId, font: ObjectId, text: &str) -> Option<()> {
    let width = page_width(document, page)?;
    // Without a list of its own the page has the fonts of all pages, and would lose them to one.
    document.get_dictionary(page).ok()?.get(b"Resources").ok()?;
    let resources = document.get_or_create_resources(page).and_then(Object::as_dict_mut).ok()?;
    if !resources.has(b"Font") {
        resources.set("Font", Dictionary::new());
    }
    let shared = resources.get(b"Font").and_then(Object::as_reference).ok();
    let fonts = match shared {
        Some(fonts) => document.get_dictionary_mut(fonts).ok()?,
        None => resources.get_mut(b"Font").and_then(Object::as_dict_mut).ok()?,
    };
    fonts.set(FONT, font);

    // What the page draws can leave its own scale behind, so it stands between a q and a Q.
    let before = document.add_object(Stream::new(Dictionary::new(), b"q\n".to_vec()));
    let contents: Vec<Object> = [before].into_iter().chain(document.get_page_contents(page)).map(Object::Reference).collect();
    document.get_dictionary_mut(page).ok()?.set("Contents", contents);
    let x = (width - text_width(text)) / 2.0;
    document.add_page_contents(page, format!("\nQ\nq BT 0.2 g /{FONT} {SIZE} Tf {x:.2} {HEIGHT} Td ({text}) Tj ET Q\n").into_bytes()).ok()
}

/// A page can have its size from all pages.
fn page_width(document: &Document, page: ObjectId) -> Option<f32> {
    let mut node = document.get_dictionary(page).ok()?;
    let size = loop {
        match node.get(b"MediaBox") {
            Ok(Object::Reference(size)) => break document.get_object(*size).ok()?,
            Ok(size) => break size,
            Err(_) => node = document.get_dictionary(node.get(b"Parent").and_then(Object::as_reference).ok()?).ok()?,
        }
    };
    let size = size.as_array().ok()?;
    Some(size.get(2)?.as_float().ok()? - size.first()?.as_float().ok()?)
}

/// Of digits, spaces and slashes in Helvetica.
fn text_width(text: &str) -> f32 {
    text.chars().map(|c| if c.is_ascii_digit() { 0.556 } else { 0.278 }).sum::<f32>() * SIZE
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The size stands with all pages, and each page has its resources in an object of its own.
    fn document(pages: usize) -> Vec<u8> {
        let mut document = Document::with_version("1.4");
        let all = document.new_object_id();
        let kids: Vec<Object> = (0..pages)
            .map(|_| {
                let content = document.add_object(Stream::new(Dictionary::new(), b"q 0.5 0 0 0.5 0 0 cm".to_vec()));
                let resources = document.add_object(dictionary! { "ProcSet" => vec!["PDF".into()] });
                document.add_object(dictionary! { "Type" => "Page", "Parent" => all, "Contents" => content, "Resources" => resources }).into()
            })
            .collect();
        document.set_object(all, dictionary! { "Type" => "Pages", "Count" => pages as i64, "Kids" => kids, "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()] });
        let catalog = document.add_object(dictionary! { "Type" => "Catalog", "Pages" => all });
        document.trailer.set("Root", catalog);
        let mut out = vec![];
        document.save_to(&mut out).unwrap();
        out
    }

    #[test]
    fn every_page_has_its_number() {
        let read = Document::load_mem(&numbered(document(3))).unwrap();
        let pages = read.get_pages();
        assert_eq!(pages.len(), 3);
        for (n, page) in pages {
            let content = String::from_utf8(read.get_page_content(page).unwrap()).unwrap();
            // Whatever the page has left open is closed before the number.
            let at = |part: &str| content.find(part).unwrap_or_else(|| panic!("{part}: {content}"));
            assert!([at("q\n"), at(" cm"), at("\nQ\n"), at("BT"), at(&format!("({n} / 3) Tj"))].is_sorted(), "{content}");
            assert!(read.get_page_fonts(page).unwrap().contains_key(FONT.as_bytes()));
        }
    }

    #[test]
    fn one_page_or_something_else_stays_as_it_is() {
        let one = document(1);
        assert_eq!(numbered(one.clone()), one);
        assert_eq!(numbered(b"no document".to_vec()), b"no document");
    }
}
