//! Reading and appending lotar's own JSON Lines files, which a full disk or a power loss can cut mid-line.

use std::fs::OpenOptions;
use std::io::{BufRead, Read, Result, Seek, SeekFrom, Write};
use std::path::Path;

/// The reader's lines like [`BufRead::lines`], without those that aren't valid UTF-8 (cut inside a character).
/// An error is a failed read.
pub(crate) fn lines(reader: impl BufRead) -> impl Iterator<Item = Result<String>> {
    reader.split(b'\n').filter_map(|line| line.map(|bytes| String::from_utf8(bytes).ok()).transpose())
}

/// Appends `line` on a line of its own, also after a cut one. A missing file is an error unless `create` is set.
pub(crate) fn append(path: &Path, create: bool, line: &str) -> Result<()> {
    let mut file = OpenOptions::new().read(true).append(true).create(create).open(path)?;
    let mut last = *b"\n";
    if file.seek(SeekFrom::End(0))? > 0 {
        file.seek(SeekFrom::End(-1))?;
        file.read_exact(&mut last)?;
    }
    let start = if last == *b"\n" { "" } else { "\n" };
    // One write per line, so lines from several processes don't interleave.
    file.write_all(format!("{start}{line}\n").as_bytes())
}
