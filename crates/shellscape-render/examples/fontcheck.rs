//! Print which font every glyph of a sample string resolves to, with the
//! default fallback and with the CJK font the renderer picks.
//!
//!     cargo run -p shellscape-render --example fontcheck -- "中文 emoji 😀 ok"

use glyphon::{Attrs, Buffer, Family, FontSystem, Metrics, Shaping};

fn main() {
    let text = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "ab 中文 😀 ─│".into());
    let mut fs = FontSystem::new();
    println!("locale: {}", fs.locale());
    println!("faces loaded: {}", fs.db().len());
    let cjk = shellscape_render::pick_cjk_family(&fs, None);
    println!("renderer CJK font: {cjk:?}");
    println!("-- default fallback (Monospace):");
    shape(&mut fs, &text, Family::Monospace);
    if let Some(cjk) = &cjk {
        println!("-- with CJK font {cjk}:");
        shape(&mut fs, &text, Family::Name(cjk));
    }
}

fn shape(fs: &mut FontSystem, text: &str, family: Family) {
    let mut buf = Buffer::new(fs, Metrics::new(15.0, 19.0));
    buf.set_text(text, &Attrs::new().family(family), Shaping::Advanced, None);
    buf.shape_until_scroll(fs, false);
    for run in buf.layout_runs() {
        for g in run.glyphs {
            let ch = &text[g.start..g.end];
            let font = fs
                .db()
                .face(g.font_id)
                .and_then(|f| f.families.first().map(|n| n.0.clone()))
                .unwrap_or_else(|| "?".into());
            println!("{ch:?} glyph_id={} w={:.1} font={font}", g.glyph_id, g.w);
        }
    }
}
