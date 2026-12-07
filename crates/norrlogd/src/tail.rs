//! Log file following.
//!
//! Reads the existing file to build history, then follows it for new lines.
//!
//! EverQuest appends to a single file per character, but the file can be
//! rotated or truncated between sessions, and the client writes partial lines.
//! The follower handles all three: it detects shrinkage as truncation, detects
//! replacement by identity, and never emits a line until its terminator
//! arrives.

use std::fs::File;
use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How often to check for new data. Fast enough that the overlay feels live
/// without spinning the disk.
pub const POLL_INTERVAL: Duration = Duration::from_millis(250);

/// What a file is, as opposed to what it is called, so a log replaced at
/// the same path is noticed. A length is not an identity: a new file at
/// least as long as what had been read looked like the old one growing.
pub(crate) type Ident = Option<(u64, u64)>;

/// The open file's identity: device and inode on Unix, volume serial and
/// file index on Windows. `None` where neither is known, which leaves only
/// the length check.
pub(crate) fn ident(file: &File) -> Ident {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        file.metadata().ok().map(|m| (m.dev(), m.ino()))
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
        };
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: GetFileInformationByHandle reads the handle and writes one
        // BY_HANDLE_FILE_INFORMATION through the pointer, nothing else. The
        // handle is valid: `file` is borrowed for the whole call, so it
        // cannot be closed under it. The pointer is to a live, initialised,
        // properly aligned struct of exactly that type, borrowed mutably and
        // not otherwise touched until the call returns. On failure (`ok` is
        // 0) the struct is not read.
        let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle() as _, &mut info) };
        (ok != 0).then(|| {
            (
                info.dwVolumeSerialNumber as u64,
                ((info.nFileIndexHigh as u64) << 32) | info.nFileIndexLow as u64,
            )
        })
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = file;
        None
    }
}

/// The file now at a path: its length and identity.
fn at_path(path: &Path) -> Option<(u64, Ident)> {
    // Opened rather than stat'ed, for the Windows identity, which is read
    // from a handle. std opens with every sharing flag, so this does not get
    // in the client's way.
    let f = File::open(path).ok()?;
    Some((f.metadata().ok()?.len(), ident(&f)))
}

/// How much of a log has been read, and of which file.
///
/// A byte count alone said too little twice. Taken from the file's length
/// when the history was written, it claimed lines the game appended after
/// the last read, and a log left then was never read to its end. And a
/// different file of the same length at the same path looked read. So the
/// count is what was actually consumed, and it carries the file's identity
/// and a fingerprint of what was read: a log counts as read only when all
/// three still hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct Mark {
    pub bytes: u64,
    pub ident: Ident,
    /// [`fingerprint`] of the first `bytes`; `None` for a mark written
    /// before there were fingerprints, which therefore never matches.
    pub print: Option<i64>,
}

/// How much of each end of what was read the fingerprint covers.
const PRINT_SPAN: u64 = 4096;

/// A fingerprint of the first `bytes` of `file`: its first and last few KB
/// and the count. Enough to tell a rewrite at the same length, which an
/// identity cannot when the file is rewritten in place, for two small reads.
/// FNV-1a, so it is the same from one build to the next.
pub(crate) fn fingerprint(file: &mut File, bytes: u64) -> std::io::Result<i64> {
    use std::io::Read;
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut eat = |b: &[u8]| {
        for &x in b {
            h ^= x as u64;
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    };
    eat(&bytes.to_le_bytes());
    for start in [0, bytes.saturating_sub(PRINT_SPAN)] {
        let n = PRINT_SPAN.min(bytes - start);
        let mut buf = vec![0u8; n as usize];
        file.seek(SeekFrom::Start(start))?;
        file.read_exact(&mut buf)?;
        eat(&buf);
    }
    Ok(h as i64)
}

impl Mark {
    /// `bytes` read of `path` from the file `ident`. Fingerprinted from the
    /// file at the path now; if that is another file, the mark has no
    /// fingerprint, so the log is read again rather than taken as read.
    pub fn taken(path: &Path, bytes: u64, ident: Ident) -> Mark {
        let print = File::open(path).ok().and_then(|mut f| {
            let same = crate::tail::ident(&f) == ident;
            let long_enough = f.metadata().ok()?.len() >= bytes;
            (same && long_enough)
                .then(|| fingerprint(&mut f, bytes).ok())
                .flatten()
        });
        Mark {
            bytes,
            ident,
            print,
        }
    }

    /// Whether the file at `path` is the one this mark was taken of, with
    /// the part read unchanged: the same file, at least as long, the same
    /// contents at the ends of what was read. A log that has only grown.
    pub fn is_start_of(&self, path: &Path) -> bool {
        let Ok(mut file) = File::open(path) else {
            return false;
        };
        let Ok(len) = file.metadata().map(|m| m.len()) else {
            return false;
        };
        self.print.is_some()
            && len >= self.bytes
            && ident(&file) == self.ident
            && fingerprint(&mut file, self.bytes).ok() == self.print
    }

    /// Whether `file`, `len` bytes long, is exactly what this mark says was
    /// read: the same file, no longer, with the same contents at its ends.
    pub fn holds_for(&self, file: &mut File, len: u64) -> bool {
        self.print.is_some()
            && len == self.bytes
            && ident(file) == self.ident
            && fingerprint(file, len).ok() == self.print
    }
}

/// A reader that counts what it hands on, for a [`Mark`] of a read that
/// went to the end of the file, however long it was by then.
pub struct Counted<R> {
    inner: R,
    bytes: u64,
}

impl<R> Counted<R> {
    pub fn new(inner: R) -> Self {
        Counted { inner, bytes: 0 }
    }

    pub fn consumed(&self) -> u64 {
        self.bytes
    }
}

impl<R: std::io::Read> std::io::Read for Counted<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.bytes += n as u64;
        Ok(n)
    }
}

/// Follows a log file, invoking a callback for each complete line.
pub struct Follower {
    path: PathBuf,
    reader: BufReader<File>,
    position: u64,
    ident: Ident,
    /// How many times the file has been replaced or truncated under this
    /// follower. Each time, reading starts again from the top of the new
    /// file, so what was read before belongs to a different file.
    generation: u64,
    /// Bytes read after `position` that do not end in a newline yet: the
    /// start of a line the game is still writing. Kept, not re-read: the
    /// reader stays after them, at `position + pending.len()`.
    /// At most [`MAX_LINE`] bytes of it (and its line ending): a longer
    /// line's rest is read past without being held.
    pending: Vec<u8>,
    /// How many bytes of the line in `pending` were read past, not kept.
    dropped: u64,
}

/// The longest line kept, the same limit a replay reads with. The client's
/// are a few hundred bytes; anything past this is damage (a file of zeros, a
/// binary written over the log), and holding it whole would grow without
/// bound. Such a line is cut here and handed on, as a replay does, and the
/// rest of it is read past a buffer at a time, never held.
pub use norrlog_core::lines::MAX_LINE;

/// Read one line of `r` through its newline, or to the end of what is there,
/// keeping at most `max` bytes of it in `buf` (counting what `buf` already
/// holds) and reading past the rest without holding it. Returns how many
/// bytes were consumed, 0 at the end, and whether the newline was reached.
///
/// `read_until` would grow `buf` to the next newline whatever its distance,
/// so a newline-free run of damage would be held whole before anything could
/// check its size.
pub(crate) fn read_line_bounded(
    r: &mut impl BufRead,
    buf: &mut Vec<u8>,
    max: usize,
) -> std::io::Result<(usize, bool)> {
    let mut used = 0;
    loop {
        let chunk = match r.fill_buf() {
            Ok(c) => c,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        if chunk.is_empty() {
            return Ok((used, false));
        }
        let (take, done) = match memchr::memchr(b'\n', chunk) {
            Some(i) => (i + 1, true),
            None => (chunk.len(), false),
        };
        let room = max.saturating_sub(buf.len());
        buf.extend_from_slice(&chunk[..take.min(room)]);
        r.consume(take);
        used += take;
        if done {
            return Ok((used, true));
        }
    }
}

impl Follower {
    pub fn open(path: impl Into<PathBuf>) -> anyhow::Result<Follower> {
        let path = path.into();
        let file = File::open(&path)?;
        let ident = ident(&file);
        Ok(Follower {
            path,
            reader: BufReader::with_capacity(1 << 20, file),
            position: 0,
            ident,
            generation: 0,
            pending: Vec::new(),
            dropped: 0,
        })
    }

    /// Open where `mark` says reading stopped, for a log read that far
    /// before. `None` when the file there is no longer the one the mark was
    /// taken of, or is shorter: checked on the handle that will be read, so
    /// a file swapped in between the check and the open is not mistaken for
    /// the old one.
    pub fn open_at(path: impl Into<PathBuf>, mark: &Mark) -> anyhow::Result<Option<Follower>> {
        let mut f = Follower::open(path)?;
        let len = f.reader.get_ref().metadata()?.len();
        let file = f.reader.get_mut();
        let same = mark.print.is_some()
            && len >= mark.bytes
            && ident(file) == mark.ident
            && fingerprint(file, mark.bytes).ok() == mark.print;
        if !same {
            return Ok(None);
        }
        f.reader.get_mut().seek(SeekFrom::Start(mark.bytes))?;
        f.reader = BufReader::with_capacity(1 << 20, f.reader.into_inner());
        f.position = mark.bytes;
        Ok(Some(f))
    }

    /// Open, skipping everything written before `cutoff`.
    ///
    /// The log is chronological, so the first line at or after the cutoff can
    /// be found by bisecting the file rather than reading it: at 163 MB and
    /// 2.4 million lines, reading to find the boundary would cost most of what
    /// skipping it saves.
    ///
    /// The seek lands mid-line, so it winds forward to the next newline before
    /// reading a timestamp — a partial line has no timestamp to compare, and
    /// treating one as the boundary would cut a fight in half.
    ///
    /// Falls back to the whole file if nothing can be read or no line carries
    /// a timestamp. A window that cannot be honoured is better served by too
    /// much history than by none.
    pub fn open_since(path: impl Into<PathBuf>, cutoff: i64) -> anyhow::Result<Follower> {
        let mut f = Follower::open(path)?;
        let len = f.reader.get_ref().metadata()?.len();
        if len == 0 {
            return Ok(f);
        }

        // Bisect on byte offset for the first line at or after the cutoff.
        let find = |file: &mut File| -> anyhow::Result<u64> {
            let (mut lo, mut hi) = (0u64, len);
            while lo < hi {
                let mid = lo + (hi - lo) / 2;
                match Follower::first_timestamp_at(file, mid)? {
                    // No timestamp between here and the end: everything at or
                    // after `mid` is unusable, so the answer is to its left.
                    None => hi = mid,
                    Some((at, _)) if at >= cutoff => hi = mid,
                    Some(_) => lo = mid + 1,
                }
            }
            Ok(Follower::first_timestamp_at(file, lo)?.map_or(0, |(_, offset)| offset))
        };
        // A read that fails part-way falls back to the whole file, as the
        // window's promise says, rather than leaving nothing followed.
        let start = find(f.reader.get_mut()).unwrap_or_else(|e| {
            eprintln!(
                "[norrlogd] could not find where the window starts ({e}); reading the whole log"
            );
            0
        });
        f.reader.get_mut().seek(SeekFrom::Start(start))?;
        f.reader = BufReader::with_capacity(1 << 20, f.reader.into_inner());
        f.position = start;
        Ok(f)
    }

    /// The timestamp of the last line carrying one, without reading the file.
    ///
    /// A window is measured from the end of the log rather than from the wall
    /// clock: log times are the client's own clock read as UTC and sit a
    /// timezone away from `SystemTime::now()`, so "the last two hours" against
    /// the system clock could select nothing at all.
    pub fn last_timestamp(path: &Path) -> anyhow::Result<Option<i64>> {
        let mut file = File::open(path)?;
        let len = file.metadata()?.len();
        if len == 0 {
            return Ok(None);
        }
        // The tail is enough: a line is a few hundred bytes and this only has
        // to find one that parses.
        let window = len.min(1 << 16);
        file.seek(SeekFrom::Start(len - window))?;
        let buf = {
            use std::io::Read;
            let mut raw = Vec::new();
            file.take(window).read_to_end(&mut raw)?;
            String::from_utf8_lossy(&raw).into_owned()
        };
        Ok(buf
            .lines()
            .rev()
            .find_map(|l| norrlog_core::parser::split_timestamp(l.trim_end()).map(|(ts, _)| ts)))
    }

    /// The timestamp of the first complete line at or after `offset`, and
    /// where that line begins.
    ///
    /// Read as bytes. An offset can land inside a multi-byte character, and
    /// reading the rest of that line as a `String` failed on a file that was
    /// valid UTF-8 throughout. Lines are decoded the way `read_available`
    /// decodes them, lossily.
    fn first_timestamp_at(file: &mut File, offset: u64) -> anyhow::Result<Option<(i64, u64)>> {
        file.seek(SeekFrom::Start(offset))?;
        let mut reader = BufReader::with_capacity(1 << 16, file);
        let mut line = Vec::new();
        let mut at = offset;
        // Anything but the very start begins mid-line; discard the remainder,
        // holding none of it.
        if offset > 0 {
            let (n, _) = read_line_bounded(&mut reader, &mut line, 0)?;
            if n == 0 {
                return Ok(None);
            }
            at += n as u64;
        }
        for _ in 0..64 {
            let (n, _) = read_line_bounded(&mut reader, &mut line, MAX_LINE)?;
            if n == 0 {
                return Ok(None);
            }
            let text = String::from_utf8_lossy(&line);
            if let Some((ts, _)) = norrlog_core::parser::split_timestamp(text.trim_end()) {
                return Ok(Some((ts, at)));
            }
            at += n as u64;
            line.clear();
        }
        Ok(None)
    }

    /// Hand `read` the part of the file before [`Follower::position`],
    /// through the handle this follower reads: the file it validated, even
    /// if another has since taken its name. Reading on afterwards starts
    /// where it would have, whatever `read` did.
    pub fn read_prefix<T>(
        &mut self,
        read: impl FnOnce(&mut dyn BufRead) -> std::io::Result<T>,
    ) -> std::io::Result<T> {
        let resume_at = self.position + self.pending.len() as u64 + self.dropped;
        let got = self
            .reader
            .seek(SeekFrom::Start(0))
            .and_then(|_| read(&mut std::io::Read::take(&mut self.reader, self.position)));
        let back = self.reader.seek(SeekFrom::Start(resume_at));
        let got = got?;
        back?;
        Ok(got)
    }

    /// The byte offset of the next line to read.
    pub fn position(&self) -> u64 {
        self.position
    }

    /// Bumped each time the file is replaced or truncated; see the field.
    /// A caller holding state built from the old file compares this before
    /// and after a read to learn that the file under it changed.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// How far this has read, as a [`Mark`]: up to the last whole line it
    /// handed on, and never a byte the game wrote after.
    pub fn mark(&self) -> Mark {
        Mark::taken(&self.path, self.position, self.ident)
    }

    /// Read every complete line currently available, calling `on_line` for each.
    ///
    /// Returns the number of lines consumed. A trailing partial line is left
    /// unconsumed so it can be completed on a later poll — emitting half a line
    /// would corrupt whatever event it belongs to.
    ///
    /// On an error, nothing after the last whole line handed on counts as
    /// read: the next call starts from there, so a failure leaves no gap.
    pub fn read_available(&mut self, on_line: impl FnMut(&str)) -> anyhow::Result<usize> {
        let got = self.read_lines(on_line);
        if got.is_err() {
            // The reader may have consumed part of a line, or more; rewind
            // to what was handed on, and read the rest again.
            let _ = self.reader.seek(SeekFrom::Start(self.position));
            self.pending = Vec::new();
            self.dropped = 0;
        }
        got
    }

    fn read_lines(&mut self, mut on_line: impl FnMut(&str)) -> anyhow::Result<usize> {
        self.handle_rotation()?;

        let mut count = 0;
        loop {
            // Appends to what an earlier poll left: only new bytes are read.
            // Room for the line ending past the limit, so a line within it
            // is kept whole.
            let held = self.pending.len();
            let (n, ended) = read_line_bounded(&mut self.reader, &mut self.pending, MAX_LINE + 2)?;
            if n == 0 {
                break; // EOF; an unfinished line stays pending.
            }
            let past = (n - (self.pending.len() - held)) as u64;
            if past > 0 && self.dropped == 0 {
                eprintln!(
                    "[norrlogd] {}: a line over {} bytes at byte {} is cut there",
                    self.path.display(),
                    MAX_LINE,
                    self.position
                );
            }
            // Bytes read past still count as read once the line is over.
            self.dropped += past;
            if !ended {
                break; // The rest of the line has not been written yet.
            }
            let mut buf = std::mem::take(&mut self.pending);
            self.position += buf.len() as u64 + self.dropped;
            self.dropped = 0;
            // Cut where a replay cuts it, so both read the same line.
            buf.truncate(MAX_LINE);

            // The client writes CRLF; trim both terminators.
            while matches!(buf.last(), Some(b'\n' | b'\r')) {
                buf.pop();
            }
            if buf.is_empty() {
                continue;
            }
            on_line(&String::from_utf8_lossy(&buf));
            count += 1;
            buf.clear();
            self.pending = buf;
        }
        Ok(count)
    }

    /// Detect truncation or replacement and reopen from the start when needed.
    fn handle_rotation(&mut self) -> anyhow::Result<()> {
        let Some((len, now)) = at_path(&self.path) else {
            return Ok(()); // File temporarily missing; try again next poll.
        };

        let replaced = now.is_some() && now != self.ident;
        // A file that shrank was truncated in place — a new session reusing the
        // same name. Either way we must start over rather than seek past the end.
        // Shorter than what was read, that is, the unfinished line included.
        let read = self.position + self.pending.len() as u64 + self.dropped;
        let truncated = len < read;

        if replaced || truncated {
            let file = File::open(&self.path)?;
            self.ident = ident(&file);
            self.reader = BufReader::with_capacity(1 << 20, file);
            self.position = 0;
            self.generation += 1;
            self.pending = Vec::new();
            self.dropped = 0;
        }
        Ok(())
    }
}

/// The metadata of a directory entry that is an EverQuest log: named
/// `eqlog_*.txt` and a file (a link to one counts). A directory or anything
/// else carrying that name is not a log, and choosing it as the newest one, or
/// reading it in a whole-directory run, fails on the first read.
pub fn game_log(entry: &std::fs::DirEntry) -> Option<std::fs::Metadata> {
    let name = entry.file_name();
    let name = name.to_string_lossy();
    if !name.starts_with("eqlog_") || !name.ends_with(".txt") {
        return None;
    }
    // Followed, unlike `DirEntry::metadata`, so a linked log still counts.
    let md = std::fs::metadata(entry.path()).ok()?;
    md.is_file().then_some(md)
}

/// Pick the most recently modified EverQuest log in a directory.
///
/// Characters each get their own `eqlog_<name>_<server>.txt`, so "the log the
/// user means" is almost always the one just written to.
/// Every log in a directory, oldest first.
///
/// `newest_log_in` answers "which character is being played", which is the
/// question a daemon asks. This one answers "what has this person got", which
/// is the question a one-shot bundle asks: the record is the union of every
/// log, and a contributor has one per character per server. Oldest first so a
/// run reads them in the order they were written and the progress it prints
/// is chronological.
pub fn logs_in(dir: &Path) -> Vec<PathBuf> {
    let mut found: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    for entry in entries.flatten() {
        let Some(md) = game_log(&entry) else { continue };
        let Ok(mtime) = md.modified() else { continue };
        found.push((mtime, entry.path()));
    }
    found.sort();
    found.into_iter().map(|(_, p)| p).collect()
}

pub fn newest_log_in(dir: &Path) -> Option<PathBuf> {
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    for entry in std::fs::read_dir(dir).ok()? {
        let Ok(entry) = entry else { continue };
        let Some(md) = game_log(&entry) else { continue };
        let Ok(mtime) = md.modified() else { continue };
        if best.as_ref().is_none_or(|(t, _)| mtime > *t) {
            best = Some((mtime, entry.path()));
        }
    }
    best.map(|(_, p)| p)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn tmpdir() -> PathBuf {
        let base = std::env::temp_dir().join(format!(
            "norrlog-test-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&base).unwrap();
        base
    }

    /// A file replaced under the follower, or cut short, is read again from
    /// its top, and the follower says so by its generation.
    #[test]
    fn a_replaced_or_truncated_file_is_a_new_generation() {
        let dir = tmpdir().join("generation");
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("eqlog_Tharn_halas.txt");
        let line = |n: u32| format!("[Tue Jul 28 10:00:{n:02} 2026] line {n}\r\n");
        std::fs::write(&log, line(1) + &line(2)).unwrap();
        let mut f = Follower::open(&log).unwrap();
        let mut seen = Vec::new();
        f.read_available(|l| seen.push(l.to_string())).unwrap();
        assert_eq!((seen.len(), f.generation()), (2, 0));

        // Replaced: a new file renamed over the name, overlapping the old.
        let next = dir.join("next.txt");
        std::fs::write(&next, line(2) + &line(3)).unwrap();
        std::fs::rename(&next, &log).unwrap();
        seen.clear();
        f.read_available(|l| seen.push(l.to_string())).unwrap();
        assert_eq!(f.generation(), 1);
        assert_eq!(seen, vec![line(2).trim_end(), line(3).trim_end()]);

        // Truncated in place, shorter than what was read.
        std::fs::write(&log, line(9)).unwrap();
        seen.clear();
        f.read_available(|l| seen.push(l.to_string())).unwrap();
        assert_eq!(f.generation(), 2);
        assert_eq!(seen, vec![line(9).trim_end()]);

        // Growing is not a new generation.
        std::fs::OpenOptions::new()
            .append(true)
            .open(&log)
            .unwrap()
            .write_all(line(10).as_bytes())
            .unwrap();
        f.read_available(|_| {}).unwrap();
        assert_eq!(f.generation(), 2);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The window's start is found even when the bisection lands inside a
    /// multi-byte character, and following carries on from there.
    #[test]
    fn a_window_over_text_that_is_not_ascii_is_found() {
        let dir = tmpdir();
        let path = dir.join("utf8.txt");
        let text = "[Tue Jul 28 12:00:00 2026] \u{e9}\u{e9}\u{e9}\u{e9}\n[Tue Jul 28 12:00:05 2026] done\n";
        std::fs::write(&path, text).unwrap();
        // Every offset, so some land inside an é.
        let mut file = File::open(&path).unwrap();
        for off in 0..text.len() as u64 {
            Follower::first_timestamp_at(&mut file, off)
                .unwrap_or_else(|e| panic!("offset {off}: {e}"));
        }
        let cutoff = norrlog_core::parser::split_timestamp("[Tue Jul 28 12:00:05 2026] done")
            .unwrap()
            .0;
        let mut f = Follower::open_since(&path, cutoff).unwrap();
        let mut got = Vec::new();
        f.read_available(|l| got.push(l.to_string())).unwrap();
        assert_eq!(got, ["[Tue Jul 28 12:00:05 2026] done"]);
        let mut w = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        writeln!(w, "[Tue Jul 28 12:00:09 2026] after").unwrap();
        got.clear();
        f.read_available(|l| got.push(l.to_string())).unwrap();
        assert_eq!(got, ["[Tue Jul 28 12:00:09 2026] after"]);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_window_over_crlf_lines_starts_at_the_right_line() {
        let dir = tmpdir();
        let path = dir.join("crlf.txt");
        let lines: Vec<String> = (0..50)
            .map(|i| format!("[Tue Jul 28 12:{:02}:00 2026] line {i}", i))
            .collect();
        std::fs::write(&path, lines.join("\r\n") + "\r\n").unwrap();
        let cutoff = norrlog_core::parser::split_timestamp(&lines[30]).unwrap().0;
        let mut f = Follower::open_since(&path, cutoff).unwrap();
        let mut got = Vec::new();
        f.read_available(|l| got.push(l.to_string())).unwrap();
        assert_eq!(got.first(), Some(&lines[30]));
        assert_eq!(got.len(), 20);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A log replaced at the same path by a file at least as long is
    /// followed from its start: a length is not an identity.
    #[test]
    fn a_replacement_as_long_as_the_old_log_is_followed() {
        let dir = tmpdir();
        let path = dir.join("replaced.txt");
        std::fs::write(&path, "aaaa\n").unwrap();
        let mut f = Follower::open(&path).unwrap();
        let mut got = Vec::new();
        f.read_available(|l| got.push(l.to_string())).unwrap();
        assert_eq!(got, ["aaaa"]);

        for (aside, new) in [("old1.txt", "bbbb\n"), ("old2.txt", "cccccccc\n")] {
            std::fs::rename(&path, dir.join(aside)).unwrap();
            std::fs::write(&path, new).unwrap();
            got.clear();
            f.read_available(|l| got.push(l.to_string())).unwrap();
            assert_eq!(got, [new.trim_end()], "the replacement, once");
        }
        let mut w = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        writeln!(w, "more").unwrap();
        got.clear();
        f.read_available(|l| got.push(l.to_string())).unwrap();
        assert_eq!(got, ["more"], "an append is not a replacement");
        got.clear();
        f.read_available(|l| got.push(l.to_string())).unwrap();
        assert!(got.is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn reads_existing_lines_then_follows_appends() {
        let dir = tmpdir();
        let path = dir.join("follow.txt");
        std::fs::write(&path, "one\ntwo\n").unwrap();

        let mut f = Follower::open(&path).unwrap();
        let mut got = Vec::new();
        f.read_available(|l| got.push(l.to_string())).unwrap();
        assert_eq!(got, vec!["one", "two"]);

        // Append and poll again; only the new line should arrive.
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        writeln!(file, "three").unwrap();
        got.clear();
        f.read_available(|l| got.push(l.to_string())).unwrap();
        assert_eq!(got, vec!["three"]);

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn strips_crlf_written_by_the_client() {
        let dir = tmpdir();
        let path = dir.join("crlf.txt");
        std::fs::write(&path, "alpha\r\nbeta\r\n").unwrap();
        let mut f = Follower::open(&path).unwrap();
        let mut got = Vec::new();
        f.read_available(|l| got.push(l.to_string())).unwrap();
        assert_eq!(
            got,
            vec!["alpha", "beta"],
            "carriage returns must be trimmed"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A half-written line must not be emitted; the client flushes in pieces.
    /// The prefix comes from the file the follower holds, not whatever has
    /// the name now, and reading goes on where it was.
    #[test]
    fn the_prefix_is_read_from_the_file_followed() {
        let dir = tmpdir();
        let path = dir.join("prefix.txt");
        std::fs::write(&path, "one\ntwo\nthr").unwrap();
        let mut f = Follower::open(&path).unwrap();
        f.read_available(|_| {}).unwrap();
        // Another file takes the name.
        let other = dir.join("other.txt");
        std::fs::write(&other, "something else entirely\n").unwrap();
        std::fs::rename(&other, &path).unwrap();
        let mut seen = String::new();
        f.read_prefix(|r| r.read_to_string(&mut seen)).unwrap();
        assert_eq!(seen, "one\ntwo\n");
        assert_eq!(f.position(), 8);
        assert_eq!(f.reader.stream_position().unwrap(), 8 + 3);
        // A failing reader leaves the follower where it was, too.
        let err = f.read_prefix(|_| -> std::io::Result<()> { Err(std::io::Error::other("no")) });
        assert!(err.is_err());
        assert_eq!(f.reader.stream_position().unwrap(), 8 + 3);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// An unfinished line is read once and kept: polls before its newline
    /// read nothing again (the reader is not wound back), and a rotation
    /// after it starts the new file from the top.
    #[test]
    fn an_unfinished_line_is_not_read_again_on_every_poll() {
        let dir = tmpdir();
        let path = dir.join("pending.txt");
        std::fs::write(&path, format!("complete\n{}", "p".repeat(5000))).unwrap();
        let mut f = Follower::open(&path).unwrap();
        let mut got = Vec::new();
        for _ in 0..3 {
            f.read_available(|l| got.push(l.to_string())).unwrap();
            assert_eq!(f.position(), 9, "the mark stays after the last whole line");
            assert_eq!(
                f.reader.stream_position().unwrap(),
                9 + 5000,
                "the reader stays after what it read"
            );
        }
        assert_eq!(got, ["complete"]);
        // Replaced by something shorter than what was read: a new file.
        std::fs::write(&path, "fresh\n").unwrap();
        got.clear();
        f.read_available(|l| got.push(l.to_string())).unwrap();
        assert_eq!(got, ["fresh"]);
        assert_eq!(f.generation(), 1);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A line past MAX_LINE is cut there and handed on, as a replay cuts
    /// it, and the rest of it is read past without being held, however far
    /// it runs before its newline. The lines after it are read as usual.
    #[test]
    fn an_oversized_line_is_cut_not_held() {
        let dir = tmpdir();
        let path = dir.join("huge.txt");
        let run = 8 << 20;
        std::fs::write(&path, format!("ok\n{}", "x".repeat(run))).unwrap();
        let mut f = Follower::open(&path).unwrap();
        let mut got = Vec::new();
        f.read_available(|l| got.push(l.to_string())).unwrap();
        assert_eq!(got, ["ok"]);
        assert!(
            f.pending.capacity() <= 2 * (MAX_LINE + 2),
            "held {} bytes of an unfinished line",
            f.pending.capacity()
        );
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        write!(file, "{}\r\nnext\n", "x".repeat(100)).unwrap();
        got.clear();
        f.read_available(|l| got.push(l.to_string())).unwrap();
        assert_eq!(got, ["x".repeat(MAX_LINE), "next".to_string()]);
        assert_eq!(f.position(), std::fs::metadata(&path).unwrap().len());

        // A replay of the same bytes reads the same lines.
        let mut replayed = Vec::new();
        norrlog_core::lines::each_line(std::io::BufReader::new(File::open(&path).unwrap()), |l| {
            replayed.push(l.to_string())
        })
        .unwrap();
        assert_eq!(replayed[1..], got[..]);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// The window's search for its first line reads past a long line
    /// without holding it, and still finds the timestamped line after it.
    #[test]
    fn a_window_start_reads_past_a_long_line() {
        let dir = tmpdir();
        let path = dir.join("window-huge.txt");
        let line = "[Tue Jul 28 10:00:01 2026] after\n";
        std::fs::write(&path, format!("{}\n{line}", "x".repeat(8 << 20))).unwrap();
        let mut file = File::open(&path).unwrap();
        let (_, at) = Follower::first_timestamp_at(&mut file, 5).unwrap().unwrap();
        assert_eq!(at, (8 << 20) + 1);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn partial_line_is_withheld_until_complete() {
        let dir = tmpdir();
        let path = dir.join("partial.txt");
        std::fs::write(&path, "complete\npar").unwrap();

        let mut f = Follower::open(&path).unwrap();
        let mut got = Vec::new();
        f.read_available(|l| got.push(l.to_string())).unwrap();
        assert_eq!(got, vec!["complete"], "partial tail must be withheld");

        // Finish the line.
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        writeln!(file, "tial").unwrap();
        got.clear();
        f.read_available(|l| got.push(l.to_string())).unwrap();
        assert_eq!(got, vec!["partial"], "line should arrive whole");

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn truncation_restarts_from_the_beginning() {
        let dir = tmpdir();
        let path = dir.join("trunc.txt");
        std::fs::write(&path, "aaa\nbbb\nccc\n").unwrap();
        let mut f = Follower::open(&path).unwrap();
        let mut got = Vec::new();
        f.read_available(|l| got.push(l.to_string())).unwrap();
        assert_eq!(got.len(), 3);

        // New session truncates and starts over.
        std::fs::write(&path, "fresh\n").unwrap();
        got.clear();
        f.read_available(|l| got.push(l.to_string())).unwrap();
        assert_eq!(
            got,
            vec!["fresh"],
            "truncation should rewind, not seek past EOF"
        );

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn newest_log_is_selected() {
        let dir = tmpdir().join("logs");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("eqlog_Old_server.txt"), "x\n").unwrap();
        std::fs::write(dir.join("notalog.txt"), "x\n").unwrap();
        // Ensure a distinct, later mtime.
        std::thread::sleep(Duration::from_millis(1100));
        std::fs::write(dir.join("eqlog_New_server.txt"), "x\n").unwrap();

        let picked = newest_log_in(&dir).unwrap();
        assert_eq!(picked.file_name().unwrap(), "eqlog_New_server.txt");
        std::fs::remove_dir_all(dir.parent().unwrap()).ok();
    }

    /// The one-shot bundle takes all of them, oldest first, and applies the
    /// same name filter. A `--logs-dir` that quietly dropped a character's
    /// log would produce a bundle that claims a source over a record missing
    /// that character -- which is the deletion `bundle::OURS` describes.
    #[test]
    fn every_log_is_taken_oldest_first() {
        let dir = tmpdir().join("logs3");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("eqlog_First_erudin.txt"), "x\n").unwrap();
        std::fs::write(dir.join("dbg.txt"), "x\n").unwrap();
        std::fs::write(dir.join("Tharn_halas-Inventory.txt"), "x\n").unwrap();
        std::thread::sleep(Duration::from_millis(1100));
        std::fs::write(dir.join("eqlog_Second_halas.txt"), "x\n").unwrap();

        let all = logs_in(&dir);
        let names: Vec<String> = all
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().to_string())
            .collect();
        assert_eq!(
            names,
            vec!["eqlog_First_erudin.txt", "eqlog_Second_halas.txt"],
            "both logs, oldest first, and nothing that is not one"
        );
        std::fs::remove_dir_all(dir.parent().unwrap()).ok();
    }

    #[test]
    fn a_directory_with_no_logs_yields_none() {
        let dir = tmpdir().join("logs4");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("dbg.txt"), "x\n").unwrap();
        assert!(logs_in(&dir).is_empty());
        std::fs::remove_dir_all(dir.parent().unwrap()).ok();
    }

    #[test]
    fn non_eqlog_files_are_ignored() {
        let dir = tmpdir().join("logs2");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("dbg.txt"), "x\n").unwrap();
        assert!(newest_log_in(&dir).is_none());
        std::fs::remove_dir_all(dir.parent().unwrap()).ok();
    }

    /// A directory carrying a log's name is not a log: written after the
    /// real one, it neither wins the newest-log choice nor joins the list a
    /// whole-directory run reads (which then stopped on "Is a directory").
    #[test]
    fn a_directory_named_like_a_log_is_not_one() {
        let dir = tmpdir().join("logs5");
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("eqlog_Tharn_halas.txt");
        std::fs::write(&log, "x\n").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::create_dir_all(dir.join("eqlog_Decoy_halas.txt")).unwrap();
        assert_eq!(newest_log_in(&dir), Some(log.clone()));
        assert_eq!(logs_in(&dir), vec![log]);
        std::fs::remove_dir_all(dir.parent().unwrap()).ok();
    }
}
