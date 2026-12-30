//! Páginas de un PDF: recuento, miniaturas (pdfium) y edición básica (lopdf):
//! quitar páginas, quedarse con algunas, rotar y reordenar. Cada edición escribe un
//! archivo nuevo; la ventana de páginas las hace sobre una sesión (copia temporal) y sólo
//! toca el original si se elige «Reemplazar original».

use anyhow::{anyhow, Context, Result};
use base64::Engine;
use iurefficient_connect::{lang, tr};
use std::path::{Path, PathBuf};

/// Número de páginas de un PDF.
pub fn page_count(pdfium: &pdfium_render::prelude::Pdfium, path: &Path) -> Result<usize> {
    let doc = pdfium.load_pdf_from_file(path, None).map_err(|e| {
        anyhow!(tr!(
            "Could not open the PDF: {e}",
            "No se pudo abrir el PDF: {e}"
        ))
    })?;
    Ok(doc.pages().len() as usize)
}

/// Tamaño (ancho, alto) en puntos de cada página, ya con su rotación aplicada.
pub fn page_sizes(pdfium: &pdfium_render::prelude::Pdfium, path: &Path) -> Result<Vec<(f32, f32)>> {
    let doc = pdfium.load_pdf_from_file(path, None).map_err(|e| {
        anyhow!(tr!(
            "Could not open the PDF: {e}",
            "No se pudo abrir el PDF: {e}"
        ))
    })?;
    Ok(doc
        .pages()
        .iter()
        .map(|p| (p.width().value, p.height().value))
        .collect())
}

/// Recorre la capa de texto de las páginas `from..=to` (1-based, recortadas al total) y
/// devuelve el total de páginas. Cada página se extrae justo antes de dársela a `visit`,
/// que devuelve `false` para no seguir: en un documento largo, leer sólo lo que se va a
/// usar es la diferencia entre milisegundos y segundos.
pub fn visit_texts(
    pdfium: &pdfium_render::prelude::Pdfium,
    path: &Path,
    from: usize,
    to: usize,
    mut visit: impl FnMut(usize, String) -> bool,
) -> Result<usize> {
    let doc = pdfium.load_pdf_from_file(path, None).map_err(|e| {
        anyhow!(tr!(
            "Could not open the PDF: {e}",
            "No se pudo abrir el PDF: {e}"
        ))
    })?;
    let pages = doc.pages();
    let total = pages.len() as usize;
    for n in from.max(1)..=to.min(total) {
        let text = pages
            .get((n - 1) as pdfium_render::prelude::PdfPageIndex)
            .map(|p| page_text(&p))
            .unwrap_or_default();
        if !visit(n, text) {
            break;
        }
    }
    Ok(total)
}

/// Texto de una página; pdfium separa las líneas con \r\n en todos los sistemas.
pub fn page_text(page: &pdfium_render::prelude::PdfPage) -> String {
    page.text()
        .map(|t| t.all().replace("\r\n", "\n"))
        .unwrap_or_default()
}

/// pdfium entrega así el guion con el que acaba una línea, y pega la palabra siguiente.
const LINE_HYPHEN: char = '\u{2}';

/// Resuelve los guiones de fin de línea. Un guion ahí puede partir una palabra
/// («transfor-mación») o ser suyo («casas-habitación»), y pdfium no los distingue. Lo dice
/// el propio documento: si la palabra unida aparece en otra parte, se une; si aparecen las
/// dos mitades sueltas, el guion se queda; si no hay pistas, se une.
pub fn resolve_line_hyphens(text: String) -> String {
    if !text.contains(LINE_HYPHEN) {
        return text;
    }
    let words: std::collections::HashSet<String> = text
        .split(|c: char| !c.is_alphanumeric() && c != LINE_HYPHEN)
        .filter(|w| !w.is_empty() && !w.contains(LINE_HYPHEN))
        .map(str::to_lowercase)
        .collect();
    let mut parts = text.split(LINE_HYPHEN);
    let mut out = String::with_capacity(text.len());
    out.push_str(parts.next().unwrap_or(""));
    for right in parts {
        // La mitad izquierda se toma de lo ya resuelto; la derecha acaba donde acabe la palabra.
        let l = &out[out
            .char_indices()
            .rev()
            .take_while(|(_, c)| c.is_alphanumeric())
            .last()
            .map_or(out.len(), |(i, _)| i)..];
        let r = &right[..right
            .find(|c: char| !c.is_alphanumeric())
            .unwrap_or(right.len())];
        if l.is_empty() || r.is_empty() {
            // No está entre dos palabras: es basura de una fuente sin tabla Unicode, no un guion.
            out.push(LINE_HYPHEN);
        } else if !r.starts_with(char::is_lowercase) {
            out.push('-');
        } else {
            let (l, r) = (l.to_lowercase(), r.to_lowercase());
            let joined = words.contains(&format!("{l}{r}"));
            if !joined && words.contains(&l) && words.contains(&r) {
                out.push('-');
            }
        }
        out.push_str(right);
    }
    out
}

/// Tamaño en píxeles de un archivo de imagen, como una sola página.
pub fn image_size(path: &Path) -> Result<Vec<(f32, f32)>> {
    let (w, h) = image::image_dimensions(path).with_context(|| {
        tr!(
            "Could not read the image {}",
            "No se pudo leer la imagen {}",
            path.display()
        )
    })?;
    Ok(vec![(w as f32, h as f32)])
}

fn jpeg_data_url(rgb: &image::RgbImage, quality: u8) -> Result<String> {
    let mut buf = Vec::new();
    let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, quality);
    enc.encode_image(rgb)?;
    Ok(format!(
        "data:image/jpeg;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(&buf)
    ))
}

/// Miniaturas (JPEG en data URL) de las páginas `indices` (0-based) a `width` píxeles.
pub fn thumbnails(
    pdfium: &pdfium_render::prelude::Pdfium,
    path: &Path,
    indices: &[usize],
    width: u32,
) -> Result<Vec<String>> {
    use pdfium_render::prelude::*;
    let doc = pdfium.load_pdf_from_file(path, None).map_err(|e| {
        anyhow!(tr!(
            "Could not open the PDF: {e}",
            "No se pudo abrir el PDF: {e}"
        ))
    })?;
    let pages = doc.pages();
    let mut out = Vec::with_capacity(indices.len());
    for &i in indices {
        let page = pages
            .get(i as pdfium_render::prelude::PdfPageIndex)
            .map_err(|e| {
                anyhow!(tr!(
                    "Page {} out of range: {e}",
                    "Página {} fuera de rango: {e}",
                    i + 1
                ))
            })?;
        let cfg = PdfRenderConfig::new().set_target_width(width as i32);
        let bitmap = page.render_with_config(&cfg).map_err(|e| {
            anyhow!(tr!(
                "Could not render page {}: {e}",
                "No se pudo dibujar la página {}: {e}",
                i + 1
            ))
        })?;
        let rgb = bitmap
            .as_image()
            .map_err(|e| anyhow!(tr!("Page {}: {e}", "Página {}: {e}", i + 1)))?
            .to_rgb8();
        out.push(jpeg_data_url(&rgb, quality_for(width))?);
    }
    Ok(out)
}

/// Las miniaturas pequeñas aguantan más compresión; las del visor, no.
fn quality_for(width: u32) -> u8 {
    if width > 400 {
        85
    } else {
        70
    }
}

/// Miniatura de un archivo de imagen (JPG, PNG, TIFF…).
pub fn image_thumbnail(path: &Path, width: u32) -> Result<String> {
    let img = image::open(path).with_context(|| {
        tr!(
            "Could not read the image {}",
            "No se pudo leer la imagen {}",
            path.display()
        )
    })?;
    let small = if img.width() > width {
        img.thumbnail(width, width * 3)
    } else {
        img
    };
    jpeg_data_url(&small.to_rgb8(), quality_for(width))
}

fn load(path: &Path) -> Result<lopdf::Document> {
    let mut doc = lopdf::Document::load(path)
        .with_context(|| tr!("Could not read {}", "No se pudo leer {}", path.display()))?;
    if doc.is_encrypted() {
        doc.decrypt("").map_err(|_| {
            anyhow!(tr!(
                "The PDF is password-protected; remove the password before editing it",
                "El PDF está protegido con contraseña; quítala antes de editarlo"
            ))
        })?;
    }
    Ok(doc)
}

/// Sesión de edición de la ventana de páginas: las ediciones se hacen sobre una copia
/// temporal, fuera de la carpeta del usuario, hasta que se guarda o se descarta.
pub fn session_start(input: &Path) -> Result<PathBuf> {
    let dir = std::env::temp_dir().join("iureocr-edicion");
    std::fs::create_dir_all(&dir)?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    let session = dir.join(format!("{}-{stamp}.pdf", std::process::id()));
    std::fs::copy(input, &session)
        .with_context(|| tr!("Could not read {}", "No se pudo leer {}", input.display()))?;
    Ok(session)
}

/// Sólo se tocan archivos de sesión (para que la interfaz no pueda pedir borrar otros).
fn check_session(session: &Path) -> Result<()> {
    let dir = std::env::temp_dir().join("iureocr-edicion");
    if session.parent() == Some(dir.as_path()) {
        Ok(())
    } else {
        Err(anyhow!(
            "no es una sesión de edición: {}",
            session.display()
        ))
    }
}

/// Temporal donde escribir la siguiente edición de la sesión (luego se renombra encima).
pub fn session_step(session: &Path) -> Result<PathBuf> {
    check_session(session)?;
    Ok(session.with_extension("next.pdf"))
}

/// Cierra un paso: el resultado pasa a ser la sesión.
pub fn session_commit(written: &Path, session: &Path) -> Result<()> {
    std::fs::rename(written, session).map_err(|e| {
        let _ = std::fs::remove_file(written);
        anyhow!(e)
    })
}

/// Guarda la sesión: como copia `<nombre> - editado.pdf` junto al original, o encima del
/// original (`replace`). Devuelve la ruta escrita. La sesión sigue existiendo.
pub fn session_save(session: &Path, original: &Path, replace: bool) -> Result<PathBuf> {
    check_session(session)?;
    let target = if replace {
        original.to_path_buf()
    } else {
        sibling_output(original, lang::pick(" - edited", " - editado"))
    };
    // Primero junto al destino y luego renombrado: nunca queda un archivo a medias.
    let name = target
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let tmp = target.with_file_name(format!(".{name}.iureocr-tmp"));
    std::fs::copy(session, &tmp)
        .and_then(|_| std::fs::rename(&tmp, &target))
        .map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            anyhow!(tr!(
                "Could not write {}: {e}",
                "No se pudo escribir {}: {e}",
                target.display()
            ))
        })?;
    Ok(target)
}

/// Descarta una sesión.
pub fn session_discard(session: &Path) -> Result<()> {
    check_session(session)?;
    let _ = std::fs::remove_file(session.with_extension("next.pdf"));
    match std::fs::remove_file(session) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}

/// Ruta libre `<stem><suffix>.pdf` junto al original (o « (2)», « (3)»… si existe).
pub fn sibling_output(input: &Path, suffix: &str) -> PathBuf {
    let dir = input
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let stem = input
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| lang::pick("document", "documento").into());
    let first = dir.join(format!("{stem}{suffix}.pdf"));
    if !first.exists() {
        return first;
    }
    for n in 2..1000 {
        let p = dir.join(format!("{stem}{suffix} ({n}).pdf"));
        if !p.exists() {
            return p;
        }
    }
    first
}

fn finish(mut doc: lopdf::Document, output: &Path) -> Result<()> {
    doc.prune_objects();
    doc.renumber_objects();
    doc.compress();
    doc.save(output).with_context(|| {
        tr!(
            "Could not write {}",
            "No se pudo escribir {}",
            output.display()
        )
    })?;
    Ok(())
}

/// Quita las páginas indicadas (1-based). Devuelve cuántas quedan.
pub fn delete_pages(input: &Path, pages: &[u32], output: &Path) -> Result<usize> {
    let mut doc = load(input)?;
    let total = doc.get_pages().len();
    let valid: Vec<u32> = pages
        .iter()
        .copied()
        .filter(|p| *p >= 1 && (*p as usize) <= total)
        .collect();
    if valid.len() >= total {
        return Err(anyhow!(tr!(
            "You cannot remove every page",
            "No se pueden quitar todas las páginas"
        )));
    }
    if valid.is_empty() {
        return Err(anyhow!(tr!(
            "There are no pages to remove",
            "No hay páginas que quitar"
        )));
    }
    doc.delete_pages(&valid);
    finish(doc, output)?;
    Ok(total - valid.len())
}

/// Conserva sólo las páginas indicadas (1-based), en su orden original.
pub fn keep_pages(input: &Path, pages: &[u32], output: &Path) -> Result<usize> {
    let doc = load(input)?;
    let total = doc.get_pages().len();
    let keep: std::collections::BTreeSet<u32> = pages
        .iter()
        .copied()
        .filter(|p| *p >= 1 && (*p as usize) <= total)
        .collect();
    if keep.is_empty() {
        return Err(anyhow!(tr!(
            "Choose at least one page",
            "Elige al menos una página"
        )));
    }
    let remove: Vec<u32> = (1..=total as u32).filter(|p| !keep.contains(p)).collect();
    if remove.is_empty() {
        return Err(anyhow!(tr!(
            "All pages are already included",
            "Ya están todas las páginas"
        )));
    }
    let mut doc = doc;
    doc.delete_pages(&remove);
    finish(doc, output)?;
    Ok(keep.len())
}

/// Gira las páginas indicadas (1-based) `degrees` grados en sentido horario (90, 180, 270).
pub fn rotate_pages(input: &Path, pages: &[u32], degrees: i64, output: &Path) -> Result<usize> {
    let mut doc = load(input)?;
    let ids = doc.get_pages();
    let delta = degrees.rem_euclid(360);
    let mut done = 0;
    for p in pages {
        let Some(&id) = ids.get(p) else { continue };
        let dict = doc
            .get_object_mut(id)
            .and_then(|o| o.as_dict_mut())
            .map_err(|e| anyhow!(tr!("Page {p}: {e}", "Página {p}: {e}")))?;
        let current = dict
            .get(b"Rotate")
            .ok()
            .and_then(|o| o.as_i64().ok())
            .unwrap_or(0);
        dict.set("Rotate", lopdf::Object::Integer((current + delta) % 360));
        done += 1;
    }
    if done == 0 {
        return Err(anyhow!(tr!(
            "There are no pages to rotate",
            "No hay páginas que rotar"
        )));
    }
    finish(doc, output)?;
    Ok(done)
}

/// Edición de páginas: `op` = "delete" | "keep" | "rotate" | "reorder"; `pages` 1-based
/// (en "reorder", todas las páginas en el orden nuevo). Escribe en `output` o, sin él, en un
/// archivo nuevo junto al original; devuelve su ruta y cuántas páginas tiene o se tocaron.
pub fn edit(
    input: &Path,
    op: &str,
    pages: &[u32],
    degrees: Option<i64>,
    output: Option<&Path>,
) -> Result<(PathBuf, usize)> {
    type Op<'a> = Box<dyn FnOnce(&Path) -> Result<usize> + 'a>;
    let (suffix, run): (&str, Op) = match op {
        "delete" => (
            lang::pick(" - pages removed", " - sin páginas"),
            Box::new(|out| delete_pages(input, pages, out)),
        ),
        "keep" => (
            lang::pick(" - pages", " - páginas"),
            Box::new(|out| keep_pages(input, pages, out)),
        ),
        "rotate" => (
            lang::pick(" - rotated", " - rotado"),
            Box::new(|out| rotate_pages(input, pages, degrees.unwrap_or(90), out)),
        ),
        "reorder" => (
            lang::pick(" - reordered", " - reordenado"),
            Box::new(|out| reorder_pages(input, pages, out)),
        ),
        other => {
            return Err(anyhow!(tr!(
                "unknown operation: {other}",
                "operación desconocida: {other}"
            )))
        }
    };
    let output = output.map_or_else(|| sibling_output(input, suffix), Path::to_path_buf);
    let n = run(&output)?;
    Ok((output, n))
}

/// Atributos que una página puede heredar de sus nodos `Pages` antecesores.
const INHERITABLE: [&[u8]; 4] = [b"Resources", b"MediaBox", b"CropBox", b"Rotate"];

/// Reordena las páginas: `order` es la lista completa de páginas (1-based) en el orden
/// nuevo. El árbol de páginas se aplana en un solo nodo `Pages`; antes se copian a cada
/// página los atributos que heredaba, para que no cambie su aspecto.
pub fn reorder_pages(input: &Path, order: &[u32], output: &Path) -> Result<usize> {
    use lopdf::{Dictionary, Object};
    let mut doc = load(input)?;
    let ids = doc.get_pages();
    let total = ids.len();
    let mut seen = std::collections::BTreeSet::new();
    if order.len() != total || !order.iter().all(|p| ids.contains_key(p) && seen.insert(*p)) {
        return Err(anyhow!(tr!(
            "The order must include each page exactly once",
            "El orden debe incluir cada página una sola vez"
        )));
    }
    if order.iter().enumerate().all(|(i, p)| *p as usize == i + 1) {
        return Err(anyhow!(tr!(
            "The pages are already in that order",
            "Las páginas ya están en ese orden"
        )));
    }
    let root_pages = doc
        .catalog()
        .and_then(|c| c.get(b"Pages"))
        .and_then(Object::as_reference)
        .map_err(|e| {
            anyhow!(tr!(
                "PDF without a page tree: {e}",
                "PDF sin árbol de páginas: {e}"
            ))
        })?;

    for &id in ids.values() {
        // Sube por los padres y copia lo que la página no define por sí misma.
        let mut inherited = Dictionary::new();
        let mut parent = doc
            .get_dictionary(id)
            .ok()
            .and_then(|d| d.get(b"Parent").ok())
            .and_then(|o| o.as_reference().ok());
        let mut guard = 0;
        while let Some(pid) = parent {
            guard += 1;
            if guard > 64 {
                break;
            }
            let Ok(pd) = doc.get_dictionary(pid) else {
                break;
            };
            for key in INHERITABLE {
                if !inherited.has(key) {
                    if let Ok(v) = pd.get(key) {
                        inherited.set(key.to_vec(), v.clone());
                    }
                }
            }
            parent = pd.get(b"Parent").ok().and_then(|o| o.as_reference().ok());
        }
        let page = doc
            .get_object_mut(id)
            .and_then(|o| o.as_dict_mut())
            .map_err(|e| anyhow!(tr!("Page: {e}", "Página: {e}")))?;
        for (k, v) in inherited.iter() {
            if !page.has(k) {
                page.set(k.clone(), v.clone());
            }
        }
        page.set("Parent", Object::Reference(root_pages));
    }

    let kids: Vec<Object> = order.iter().map(|p| Object::Reference(ids[p])).collect();
    let pages = doc
        .get_object_mut(root_pages)
        .and_then(|o| o.as_dict_mut())
        .map_err(|e| anyhow!(tr!("Page tree: {e}", "Árbol de páginas: {e}")))?;
    pages.set("Kids", Object::Array(kids));
    pages.set("Count", Object::Integer(total as i64));
    for key in INHERITABLE {
        pages.remove(key);
    }
    finish(doc, output)?;
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `IUREOCR_TEST_PDF=/ruta/escaneo.pdf cargo test -- --ignored`: quita, conserva y rota.
    #[test]
    #[ignore]
    fn edita_paginas() {
        let Ok(pdf) = std::env::var("IUREOCR_TEST_PDF") else {
            return;
        };
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
        let pdfium =
            crate::ocr::pdfium(Some(&manifest.join("resources").join("pdfium"))).expect("pdfium");
        let input = Path::new(&pdf);
        let n = page_count(pdfium, input).expect("páginas");
        assert!(n >= 2);
        let sizes = page_sizes(pdfium, input).expect("tamaños");
        assert_eq!(sizes.len(), n);
        assert!(sizes.iter().all(|(w, h)| *w > 0.0 && *h > 0.0));
        let thumbs = thumbnails(pdfium, input, &[0, 1], 120).expect("miniaturas");
        assert_eq!(thumbs.len(), 2);
        assert!(thumbs[0].starts_with("data:image/jpeg;base64,"));

        let out = std::env::temp_dir().join("iureocr-pdf-test");
        let _ = std::fs::remove_dir_all(&out);
        std::fs::create_dir_all(&out).unwrap();
        let sin2 = out.join("sin-pagina-2.pdf");
        assert_eq!(delete_pages(input, &[2], &sin2).expect("quitar"), n - 1);
        assert_eq!(page_count(pdfium, &sin2).unwrap(), n - 1);
        let solo2 = out.join("solo-pagina-2.pdf");
        assert_eq!(keep_pages(input, &[2], &solo2).expect("conservar"), 1);
        assert_eq!(page_count(pdfium, &solo2).unwrap(), 1);
        let mut order: Vec<u32> = (1..=n as u32).rev().collect();
        let reord = out.join("reordenado.pdf");
        assert_eq!(reorder_pages(input, &order, &reord).expect("reordenar"), n);
        let a = thumbnails(pdfium, input, &[0], 60).unwrap();
        let b = thumbnails(pdfium, &reord, &[n - 1], 60).unwrap();
        assert_eq!(a, b, "la primera página debe quedar al final");
        order.push(1);
        assert!(reorder_pages(input, &order, &out.join("y.pdf")).is_err());
        let rot = out.join("rotado.pdf");
        assert_eq!(rotate_pages(input, &[1], 90, &rot).expect("rotar"), 1);
        assert_eq!(page_count(pdfium, &rot).unwrap(), n);
        assert!(delete_pages(
            input,
            &(1..=n as u32).collect::<Vec<_>>(),
            &out.join("x.pdf")
        )
        .is_err());
    }
}

#[cfg(test)]
mod guiones {
    use super::resolve_line_hyphens as r;

    #[test]
    fn guiones_de_fin_de_linea() {
        let f = |s: &str| r(s.to_string());
        assert_eq!(f("la transfor\u{2}mación total"), "la transformación total");
        // Las dos mitades existen por su cuenta: es un compuesto.
        assert_eq!(
            f("casas\u{2}habitación; dos casas y una habitación"),
            "casas-habitación; dos casas y una habitación"
        );
        // …salvo que la palabra unida también aparezca.
        assert_eq!(
            f("compra\u{2}venta: la compra, la venta y la Compraventa"),
            "compraventa: la compra, la venta y la Compraventa"
        );
        assert_eq!(f("XXIX\u{2}N y 2024\u{2}2025"), "XXIX-N y 2024-2025");
        assert_eq!(f("a\u{2}b\u{2}c"), "abc");
        // Fuentes sin tabla Unicode: no se toca.
        assert_eq!(f("\u{4}\u{2}\u{3} x\u{2}"), "\u{4}\u{2}\u{3} x\u{2}");
        assert_eq!(f("nada"), "nada");
    }
}

#[cfg(test)]
mod hilos {
    use super::*;

    /// `IUREOCR_TEST_PDF=… cargo test -- --ignored`: miniaturas y tamaños pedidos desde
    /// varios hilos a la vez, como hacen la lista, la cuadrícula y el visor.
    #[test]
    #[ignore]
    fn miniaturas_en_hilos() {
        let pdf = std::env::var("IUREOCR_TEST_PDF").unwrap();
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
        let pdfium = crate::ocr::pdfium(Some(&manifest.join("resources").join("pdfium"))).unwrap();
        let n = page_count(pdfium, Path::new(&pdf)).unwrap();
        let hs: Vec<_> = (0..4)
            .map(|t| {
                let pdf = pdf.clone();
                std::thread::spawn(move || {
                    for r in 0..3 {
                        let idx: Vec<usize> = (0..n).filter(|i| (i + t + r) % 2 == 0).collect();
                        thumbnails(pdfium, Path::new(&pdf), &idx, 160).unwrap();
                        page_sizes(pdfium, Path::new(&pdf)).unwrap();
                    }
                })
            })
            .collect();
        for h in hs {
            h.join().unwrap();
        }
    }
}

#[cfg(test)]
mod sesion {
    use super::*;

    #[test]
    fn guardar_como_copia_o_reemplazar_y_descartar() {
        let dir = std::env::temp_dir().join(format!("iureocr-sesion-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let original = dir.join("doc.pdf");
        std::fs::write(&original, b"v1").unwrap();

        let s = session_start(&original).unwrap();
        let step = session_step(&s).unwrap();
        std::fs::write(&step, b"v2").unwrap();
        session_commit(&step, &s).unwrap();
        assert_eq!(
            std::fs::read(&original).unwrap(),
            b"v1",
            "el original no se toca"
        );

        let copy = session_save(&s, &original, false).unwrap();
        assert_ne!(copy, original);
        assert_eq!(std::fs::read(&copy).unwrap(), b"v2");
        assert_eq!(session_save(&s, &original, true).unwrap(), original);
        assert_eq!(std::fs::read(&original).unwrap(), b"v2");

        session_discard(&s).unwrap();
        assert!(!s.exists());
        // Fuera de la carpeta de sesiones no se borra nada.
        assert!(session_discard(&original).is_err());
        assert!(original.exists());
        std::fs::remove_dir_all(&dir).ok();
    }
}
