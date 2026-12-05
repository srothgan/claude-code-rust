// SPDX-License-Identifier: Apache-2.0

use pulldown_cmark::{Event, Options, Parser};
use std::fs;
use std::path::{Path, PathBuf};

fn collect_chapters(directory: &Path, files: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            collect_chapters(&path, files)?;
        } else if path.extension().is_some_and(|ext| ext == "md") {
            files.push(path);
        }
    }
    Ok(())
}

#[test]
fn book_and_agent_instructions_keep_prose_on_one_source_line() -> std::io::Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = vec![root.join("AGENTS.md"), root.join("CLAUDE.md")];
    collect_chapters(&root.join("docs/src"), &mut files)?;
    let mut wrapped = Vec::new();
    for path in files {
        let markdown = fs::read_to_string(&path)?;
        for (event, range) in Parser::new_ext(&markdown, Options::ENABLE_TABLES).into_offset_iter()
        {
            if event == Event::SoftBreak {
                let line = markdown[..range.start].lines().count();
                wrapped.push(format!("{}:{line}", path.display()));
            }
        }
    }
    assert!(wrapped.is_empty(), "Join soft-wrapped prose at\n{}", wrapped.join("\n"));
    Ok(())
}
