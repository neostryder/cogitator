//! The Cogitator mark: a brass cog with an eye, drawn as SVG so one source serves the browser tab, the installed app and the tray.
//!
//! The eye is shut while the cabinet is patient and open while it serves. In the tray form a ring around the eye shows how much
//! of the memory budget is in use, and a dot appears only when something needs attention or has failed.

const UMBER: &str = "#13100d";
const BRASS: &str = "#c9a45c";
const AMBER: &str = "#ffb454";
const RED: &str = "#ff6b5e";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dot {
    None,
    Amber,
    Red,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Form {
    /// The rounded-square app icon: toothed cog ring around the eye.
    App,
    /// The same mark full-bleed for platforms that crop to a circle or squircle.
    Maskable,
    /// A disk with a ledger ring, for the tray and the tab at small sizes.
    Tray,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    pub form: Form,
    pub open: bool,
    /// Share of the memory budget in use, 0 to 1. Drawn only in the tray form.
    pub ledger: f32,
    pub dot: Dot,
}

impl Look {
    pub const fn app() -> Look {
        Look { form: Form::App, open: true, ledger: 0.0, dot: Dot::None }
    }

    pub const fn maskable() -> Look {
        Look { form: Form::Maskable, open: true, ledger: 0.0, dot: Dot::None }
    }

    pub const fn tray(open: bool, ledger: f32, dot: Dot) -> Look {
        Look { form: Form::Tray, open, ledger, dot }
    }
}

fn eye(open: bool, big: bool) -> String {
    if big {
        if open {
            format!(
                r#"<path d="M19 32 Q32 22 45 32 Q32 42 19 32Z" fill="none" stroke="{BRASS}" stroke-width="2" stroke-linejoin="round"/><circle cx="32" cy="32" r="4.6" fill="{BRASS}"/><circle cx="32" cy="32" r="1.9" fill="{UMBER}"/>"#
            )
        } else {
            format!(
                r#"<path d="M19 31 Q32 38 45 31" fill="none" stroke="{BRASS}" stroke-width="2" stroke-linecap="round"/><path d="M25 35 L24 38 M32 36.5 L32 39.5 M39 35 L40 38" stroke="{BRASS}" stroke-width="1.6" stroke-linecap="round"/>"#
            )
        }
    } else if open {
        format!(
            r#"<path d="M13 32 Q32 15 51 32 Q32 49 13 32Z" fill="none" stroke="{BRASS}" stroke-width="3.2" stroke-linejoin="round"/><circle cx="32" cy="32" r="6.5" fill="{BRASS}"/><circle cx="32" cy="32" r="2.6" fill="{UMBER}"/>"#
        )
    } else {
        format!(
            r#"<path d="M14 31 Q32 43 50 31" fill="none" stroke="{BRASS}" stroke-width="3.2" stroke-linecap="round"/><path d="M22 37.5 L20 42 M32 40.5 L32 45.5 M42 37.5 L44 42" stroke="{BRASS}" stroke-width="2.6" stroke-linecap="round"/>"#
        )
    }
}

/// The mark as a standalone SVG document on a 64 by 64 grid.
pub fn svg(look: &Look) -> String {
    let mut out = String::from(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64">"#);
    match look.form {
        Form::App | Form::Maskable => {
            if look.form == Form::App {
                out.push_str(&format!(r##"<rect width="64" height="64" rx="14" fill="{UMBER}" stroke="#3a2f22" stroke-width="1"/>"##));
            } else {
                out.push_str(&format!(r#"<rect width="64" height="64" fill="{UMBER}"/>"#));
            }
            out.push_str(&format!(
                r##"<circle cx="32" cy="32" r="21.5" fill="none" stroke="{BRASS}" stroke-width="6" stroke-dasharray="5.63 5.63"/><circle cx="32" cy="32" r="18" fill="#1d1812" stroke="{BRASS}" stroke-width="2"/>"##
            ));
            out.push_str(&eye(look.open, true));
        }
        Form::Tray => {
            let len = look.ledger.clamp(0.0, 1.0) * 157.08;
            out.push_str(&format!(
                r#"<circle cx="32" cy="32" r="30" fill="{UMBER}"/><circle cx="32" cy="32" r="25" fill="none" stroke="{BRASS}" stroke-opacity="0.25" stroke-width="5"/>"#
            ));
            if len > 0.5 {
                out.push_str(&format!(
                    r#"<circle cx="32" cy="32" r="25" fill="none" stroke="{BRASS}" stroke-width="5" stroke-linecap="round" stroke-dasharray="{len:.1} 157.1" transform="rotate(-90 32 32)"/>"#
                ));
            }
            out.push_str(&eye(look.open, false));
            let dot = match look.dot {
                Dot::None => None,
                Dot::Amber => Some(AMBER),
                Dot::Red => Some(RED),
            };
            if let Some(color) = dot {
                out.push_str(&format!(r#"<circle cx="51" cy="51" r="9" fill="{color}" stroke="{UMBER}" stroke-width="3"/>"#));
            }
        }
    }
    out.push_str("</svg>");
    out
}

/// Render the mark to straight (not premultiplied) RGBA at `size` pixels square.
pub fn rgba(look: &Look, size: u32) -> Option<Vec<u8>> {
    let pixmap = render(look, size)?;
    let mut data = pixmap.take();
    for px in data.as_chunks_mut::<4>().0 {
        let a = px[3] as u32;
        if a != 0 && a != 255 {
            for c in &mut px[..3] {
                *c = ((*c as u32 * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
    Some(data)
}

/// Render the mark to a PNG file's bytes at `size` pixels square.
pub fn png(look: &Look, size: u32) -> Option<Vec<u8>> {
    render(look, size)?.encode_png().ok()
}

fn render(look: &Look, size: u32) -> Option<resvg::tiny_skia::Pixmap> {
    let tree = resvg::usvg::Tree::from_str(&svg(look), &resvg::usvg::Options::default(), &resvg::usvg::Resolvers::default()).ok()?;
    let mut pixmap = resvg::tiny_skia::Pixmap::new(size, size)?;
    let scale = size as f32 / 64.0;
    resvg::render(&tree, resvg::tiny_skia::Transform::from_scale(scale, scale), &mut pixmap.as_mut());
    Some(pixmap)
}

/// A Windows icon file holding PNG images at the given sizes.
pub fn ico(look: &Look, sizes: &[u32]) -> Option<Vec<u8>> {
    let images: Vec<(u32, Vec<u8>)> = sizes.iter().filter_map(|s| png(look, *s).map(|p| (*s, p))).collect();
    if images.is_empty() {
        return None;
    }
    let mut out = Vec::new();
    out.extend_from_slice(&[0, 0, 1, 0]);
    out.extend_from_slice(&(images.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * images.len() as u32;
    for (size, data) in &images {
        let dim = if *size >= 256 { 0 } else { *size as u8 };
        out.extend_from_slice(&[dim, dim, 0, 0, 1, 0, 32, 0]);
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        offset += data.len() as u32;
    }
    for (_, data) in &images {
        out.extend_from_slice(data);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_form_renders_and_has_ink() {
        for look in [Look::app(), Look::maskable(), Look::tray(false, 0.4, Dot::None), Look::tray(true, 1.0, Dot::Amber), Look::tray(false, 0.0, Dot::Red)] {
            let data = rgba(&look, 48).expect("renders");
            assert_eq!(data.len(), 48 * 48 * 4);
            assert!(data.as_chunks::<4>().0.iter().any(|p| p[3] > 0), "{look:?} drew nothing");
        }
    }

    #[test]
    fn the_dot_changes_the_picture() {
        let plain = rgba(&Look::tray(true, 0.5, Dot::None), 32).unwrap();
        let amber = rgba(&Look::tray(true, 0.5, Dot::Amber), 32).unwrap();
        assert_ne!(plain, amber);
    }

    #[test]
    fn png_and_ico_have_their_signatures() {
        let p = png(&Look::app(), 64).unwrap();
        assert_eq!(&p[..8], b"\x89PNG\r\n\x1a\n");
        let i = ico(&Look::tray(true, 0.5, Dot::None), &[16, 32, 48]).unwrap();
        assert_eq!(&i[..6], &[0, 0, 1, 0, 3, 0]);
    }
}
