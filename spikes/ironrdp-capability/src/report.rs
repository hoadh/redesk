//! Markdown matrix writer and PNG framebuffer dumps.

use std::fmt::Write as _;
use std::fs::File;
use std::io::BufWriter;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::types::CheckResult;

/// Write an RGBA32 framebuffer as PNG.
pub fn write_png(path: &Path, rgba: &[u8], width: u16, height: u16) -> Result<()> {
    let file = File::create(path).with_context(|| format!("create {}", path.display()))?;
    let mut enc = png::Encoder::new(BufWriter::new(file), u32::from(width), u32::from(height));
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut w = enc.write_header().context("png header")?;
    w.write_image_data(rgba).context("png data")?;
    Ok(())
}

pub fn render_markdown(results: &[CheckResult]) -> String {
    let mut s =
        String::from("# G2a capability run\n\n| # | Capability | Status |\n|---|---|---|\n");
    for r in results {
        let _ = writeln!(s, "| {} | {} | {} |", r.id, r.name, r.status);
    }
    for r in results {
        let _ = writeln!(s, "\n## Row {} - {} ({})\n", r.id, r.name, r.status);
        for e in &r.evidence {
            let _ = writeln!(s, "- {e}");
        }
        for n in &r.notes {
            let _ = writeln!(s, "- NOTE: {n}");
        }
        for a in &r.artifacts {
            let _ = writeln!(s, "- artifact: `{}`", a.display());
        }
    }
    s
}

pub fn write_markdown(out: &Path, tag: &str, results: &[CheckResult]) -> Result<PathBuf> {
    let path = out.join(format!("report-{tag}.md"));
    std::fs::write(&path, render_markdown(results))
        .with_context(|| format!("write {}", path.display()))?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Status;

    #[test]
    fn markdown_contains_row_and_status() {
        let mut r = CheckResult::new(9, "rdpfile").with(Status::Pass);
        r.evidence.push("parsed".into());
        let md = render_markdown(&[r]);
        assert!(md.contains("| 9 | rdpfile | PASS |"));
        assert!(md.contains("- parsed"));
    }

    #[test]
    fn png_roundtrip_writes_file() {
        let dir = std::env::temp_dir().join("g2a-png-test");
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("t.png");
        write_png(&p, &[255u8; 4 * 4], 2, 2).unwrap();
        assert!(std::fs::metadata(&p).unwrap().len() > 8);
    }
}
