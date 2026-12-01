//! A small reader of PDF objects, for what PDFium does not hand out: the
//! 3D annotations' streams (`/3DD`, a RichMedia asset's embedded file) and
//! their views. It reads the cross-reference tables and streams (with
//! `/Prev` and `/XRefStm`), object streams, and the Flate, ASCIIHex and
//! ASCII85 filters with PNG predictors; a file whose cross-references do
//! not lead to the objects is scanned for them. Encrypted files are
//! refused: their strings and streams would need the security handler.
//! Positional reads of the file, no lock on it, as the engine's.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::Read;
use std::path::Path;

#[derive(Clone, Debug, PartialEq)]
pub enum Obj {
    Null,
    Bool(bool),
    Int(i64),
    Real(f64),
    Str(Vec<u8>),
    Name(Vec<u8>),
    Array(Vec<Obj>),
    Dict(Dict),
    Ref(u32, u16),
    Stream(Stream),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Dict(pub Vec<(Vec<u8>, Obj)>);

#[derive(Clone, Debug, PartialEq)]
pub struct Stream {
    pub dict: Dict,
    /// As stored, filters not applied.
    pub raw: Vec<u8>,
}

impl Dict {
    pub fn get(&self, key: &str) -> Option<&Obj> {
        self.0.iter().rev().find(|(k, _)| k == key.as_bytes()).map(|(_, v)| v)
    }
}

impl Obj {
    pub fn as_int(&self) -> Option<i64> {
        match self {
            Obj::Int(i) => Some(*i),
            Obj::Real(r) if r.is_finite() => Some(*r as i64),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Obj::Int(i) => Some(*i as f64),
            Obj::Real(r) => Some(*r),
            _ => None,
        }
    }

    pub fn as_name(&self) -> Option<&[u8]> {
        match self {
            Obj::Name(n) => Some(n),
            _ => None,
        }
    }

    pub fn is_name(&self, name: &str) -> bool {
        self.as_name() == Some(name.as_bytes())
    }

    /// A dictionary, or a stream's.
    pub fn as_dict(&self) -> Option<&Dict> {
        match self {
            Obj::Dict(d) => Some(d),
            Obj::Stream(s) => Some(&s.dict),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[Obj]> {
        match self {
            Obj::Array(a) => Some(a),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&[u8]> {
        match self {
            Obj::Str(s) => Some(s),
            _ => None,
        }
    }
}

/// A PDF text string: UTF-16BE after its byte order mark, UTF-8 after
/// its own (PDF 2.0), else PDFDocEncoding, taken as Latin-1.
pub fn text_string(s: &[u8]) -> String {
    if s.len() >= 2 && s[0] == 0xfe && s[1] == 0xff {
        let units: Vec<u16> = s[2..].as_chunks::<2>().0.iter().map(|c| u16::from_be_bytes(*c)).collect();
        return String::from_utf16_lossy(&units);
    }
    if s.starts_with(&[0xef, 0xbb, 0xbf]) {
        return String::from_utf8_lossy(&s[3..]).into_owned();
    }
    s.iter().map(|&b| b as char).collect()
}

#[derive(Debug)]
pub enum Error {
    Io(std::io::Error),
    /// Not a PDF the reader can follow.
    Bad(String),
    Encrypted,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Io(e) => write!(f, "{e}"),
            Error::Bad(e) => write!(f, "{e}"),
            Error::Encrypted => write!(f, "the document is encrypted"),
        }
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Error {
        Error::Io(e)
    }
}

fn bad<T>(what: impl Into<String>) -> Result<T, Error> {
    Err(Error::Bad(what.into()))
}

/// Where the bytes come from: a file read at positions, or memory (tests).
enum Source {
    File(File, u64),
    #[cfg_attr(not(test), allow(dead_code))]
    Memory(Vec<u8>),
}

impl Source {
    fn len(&self) -> u64 {
        match self {
            Source::File(_, len) => *len,
            Source::Memory(v) => v.len() as u64,
        }
    }

    /// Up to `len` bytes at `pos`, fewer at the end of the file.
    fn read(&self, pos: u64, len: usize) -> Result<Vec<u8>, Error> {
        let total = self.len();
        if pos >= total {
            return Ok(Vec::new());
        }
        let len = len.min((total - pos) as usize);
        match self {
            Source::Memory(v) => Ok(v[pos as usize..pos as usize + len].to_vec()),
            Source::File(f, _) => {
                let mut buf = vec![0u8; len];
                let mut done = 0;
                while done < len {
                    let n = read_at(f, &mut buf[done..], pos + done as u64)?;
                    if n == 0 {
                        break;
                    }
                    done += n;
                }
                buf.truncate(done);
                Ok(buf)
            }
        }
    }
}

#[cfg(windows)]
fn read_at(f: &File, buf: &mut [u8], pos: u64) -> std::io::Result<usize> {
    std::os::windows::fs::FileExt::seek_read(f, buf, pos)
}

#[cfg(not(windows))]
fn read_at(f: &File, buf: &mut [u8], pos: u64) -> std::io::Result<usize> {
    std::os::unix::fs::FileExt::read_at(f, buf, pos)
}

#[derive(Clone, Copy, Debug)]
enum Entry {
    /// At this offset in the file.
    At(u64),
    /// The `index`th object of object stream `stream`.
    InStream(u32, u32),
}

/// An object stream decoded: each object's number and offset in `data`.
struct ObjStm {
    objects: Vec<(u32, usize)>,
    data: Vec<u8>,
}

pub struct Reader {
    src: Source,
    xref: HashMap<u32, Entry>,
    pub trailer: Dict,
    /// From scanning the file, made when the cross-references failed.
    scanned: Option<HashMap<u32, Entry>>,
    streams: HashMap<u32, std::rc::Rc<ObjStm>>,
    /// Objects being resolved: a `/Length` that refers to itself.
    resolving: HashSet<u32>,
}

/// The longest chunk an object is read in before the reader gives up.
const MAX_CHUNK: usize = 64 << 20;

impl Reader {
    pub fn open(path: &Path) -> Result<Reader, Error> {
        let file = std::fs::OpenOptions::new().read(true).share_mode_all().open(path)?;
        let len = file.metadata()?.len();
        Reader::new(Source::File(file, len))
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn from_bytes(bytes: Vec<u8>) -> Result<Reader, Error> {
        Reader::new(Source::Memory(bytes))
    }

    fn new(src: Source) -> Result<Reader, Error> {
        let mut r = Reader { src, xref: HashMap::new(), trailer: Dict::default(), scanned: None, streams: HashMap::new(), resolving: HashSet::new() };
        if r.load_xref().is_err() || r.trailer.get("Root").is_none() {
            r.xref.clear();
            r.scan()?;
        }
        if r.trailer.get("Encrypt").is_some() {
            return Err(Error::Encrypted);
        }
        Ok(r)
    }

    /// The document catalog.
    pub fn root(&mut self) -> Result<Dict, Error> {
        let root = self.trailer.get("Root").cloned().unwrap_or(Obj::Null);
        match self.resolve(&root)? {
            Obj::Dict(d) => Ok(d),
            _ => bad("no document catalog"),
        }
    }

    /// `obj` with references followed (one level: the object referred to).
    pub fn resolve(&mut self, obj: &Obj) -> Result<Obj, Error> {
        match obj {
            Obj::Ref(num, _) => self.get(*num),
            other => Ok(other.clone()),
        }
    }

    /// Object `num`; `Null` when there is none.
    pub fn get(&mut self, num: u32) -> Result<Obj, Error> {
        if !self.resolving.insert(num) {
            return bad(format!("object {num} refers to itself"));
        }
        let result = self.get_inner(num);
        self.resolving.remove(&num);
        result
    }

    fn get_inner(&mut self, num: u32) -> Result<Obj, Error> {
        if let Some(entry) = self.xref.get(&num).copied()
            && let Ok(Some(obj)) = self.load(num, entry)
        {
            return Ok(obj);
        }
        // The cross-references lead nowhere (an offset off by some bytes,
        // a damaged file): the file is scanned for it.
        if self.scanned.is_none() {
            self.scan()?;
        }
        let entry = self.scanned.as_ref().and_then(|s| s.get(&num).copied());
        match entry {
            Some(entry) => Ok(self.load(num, entry)?.unwrap_or(Obj::Null)),
            None => Ok(Obj::Null),
        }
    }

    /// The object at `entry`, if it is object `num`.
    fn load(&mut self, num: u32, entry: Entry) -> Result<Option<Obj>, Error> {
        match entry {
            Entry::At(offset) => {
                let (n, obj) = self.read_indirect(offset)?;
                Ok((n == num).then_some(obj))
            }
            Entry::InStream(stream, index) => {
                let stm = self.object_stream(stream)?;
                let Some(&(n, at)) = stm.objects.get(index as usize) else { return Ok(None) };
                let at = if n == num {
                    at
                } else {
                    // The index is off: the object by its number.
                    match stm.objects.iter().find(|(n, _)| *n == num) {
                        Some(&(_, at)) => at,
                        None => return Ok(None),
                    }
                };
                let mut lex = Lexer::new(stm.data.get(at..).unwrap_or(&[]));
                Ok(Some(parse(&mut lex).map_err(|e| Error::Bad(format!("object {num}: {e:?}")))?))
            }
        }
    }

    fn object_stream(&mut self, num: u32) -> Result<std::rc::Rc<ObjStm>, Error> {
        if let Some(s) = self.streams.get(&num) {
            return Ok(s.clone());
        }
        let Obj::Stream(stream) = self.get(num)? else { return bad(format!("object stream {num} is not a stream")) };
        let mut data = self.decode(&stream)?;
        // A number at the very end would read as cut off.
        data.push(b' ');
        let n = stream.dict.get("N").and_then(Obj::as_int).unwrap_or(0).max(0) as usize;
        let first = stream.dict.get("First").and_then(Obj::as_int).unwrap_or(0).max(0) as usize;
        let header = [&data[..first.min(data.len())], b" "].concat();
        let mut lex = Lexer::new(&header);
        let mut objects = Vec::with_capacity(n.min(100_000));
        for _ in 0..n {
            match (lex.token(), lex.token()) {
                (Ok(Tok::Int(o)), Ok(Tok::Int(off))) if o >= 0 && off >= 0 => objects.push((o as u32, first + off as usize)),
                _ => break,
            }
        }
        if self.streams.len() > 64 {
            self.streams.clear();
        }
        let stm = std::rc::Rc::new(ObjStm { objects, data });
        self.streams.insert(num, stm.clone());
        Ok(stm)
    }

    /// The bytes of `stream` with its filters applied.
    pub fn decode(&mut self, stream: &Stream) -> Result<Vec<u8>, Error> {
        let filters: Vec<Obj> = match stream.dict.get("Filter").map(|f| self.resolve(f)).transpose()? {
            Some(Obj::Array(a)) => a,
            Some(Obj::Null) | None => Vec::new(),
            Some(other) => vec![other],
        };
        let params: Vec<Obj> = match stream.dict.get("DecodeParms").or_else(|| stream.dict.get("DP")).map(|p| self.resolve(p)).transpose()? {
            Some(Obj::Array(a)) => a,
            Some(Obj::Null) | None => Vec::new(),
            Some(other) => vec![other],
        };
        let mut data = stream.raw.clone();
        for (i, filter) in filters.iter().enumerate() {
            let param = match params.get(i) {
                Some(p) => self.resolve(p)?,
                None => Obj::Null,
            };
            let name = filter.as_name().unwrap_or(b"");
            data = match name {
                b"FlateDecode" | b"Fl" => predict(inflate(&data)?, param.as_dict())?,
                b"ASCIIHexDecode" | b"AHx" => ascii_hex(&data),
                b"ASCII85Decode" | b"A85" => ascii85(&data)?,
                other => return bad(format!("the filter {} is not supported", String::from_utf8_lossy(other))),
            };
        }
        Ok(data)
    }

    /// The object at `offset`: `num gen obj … endobj`.
    fn read_indirect(&mut self, offset: u64) -> Result<(u32, Obj), Error> {
        let mut size = 16 << 10;
        loop {
            let chunk = self.src.read(offset, size)?;
            let whole = (chunk.len() as u64) < size as u64 || offset + chunk.len() as u64 >= self.src.len();
            let mut lex = Lexer::new(&chunk);
            let parsed = (|| -> Result<(u32, Obj, Option<usize>), PErr> {
                let num = match lex.token()? {
                    Tok::Int(n) if n >= 0 => n as u32,
                    _ => return Err(PErr::Bad("no object number")),
                };
                lex.token()?;
                if lex.token()? != Tok::Kw(b"obj") {
                    return Err(PErr::Bad("no obj"));
                }
                let obj = parse(&mut lex)?;
                // A stream: its data starts after the keyword's line end.
                let save = lex.pos;
                match lex.token() {
                    Ok(Tok::Kw(b"stream")) => {
                        let mut p = lex.pos;
                        if chunk.get(p) == Some(&b'\r') {
                            p += 1;
                        }
                        if chunk.get(p) == Some(&b'\n') {
                            p += 1;
                        }
                        Ok((num, obj, Some(p)))
                    }
                    _ => {
                        lex.pos = save;
                        Ok((num, obj, None))
                    }
                }
            })();
            match parsed {
                Ok((num, Obj::Dict(dict), Some(start))) => {
                    let raw = self.stream_data(&dict, offset + start as u64)?;
                    return Ok((num, Obj::Stream(Stream { dict, raw })));
                }
                Ok((num, obj, _)) => return Ok((num, obj)),
                Err(PErr::Short) if !whole && size < MAX_CHUNK => size *= 4,
                Err(e) => return bad(format!("object at {offset}: {e:?}")),
            }
        }
    }

    /// A stream's data at `start`: `/Length` bytes when `endstream`
    /// follows them, else up to the first `endstream`.
    fn stream_data(&mut self, dict: &Dict, start: u64) -> Result<Vec<u8>, Error> {
        let length = match dict.get("Length") {
            Some(l) => self.resolve(l)?.as_int(),
            None => None,
        };
        if let Some(len) = length.filter(|&l| l >= 0 && start + l as u64 <= self.src.len()) {
            let len = len as usize;
            let tail = self.src.read(start + len as u64, 32)?;
            let rest = tail.iter().position(|b| !b" \r\n\t\x0c\0".contains(b)).map(|p| &tail[p..]).unwrap_or(&[]);
            if rest.starts_with(b"endstream") || start + len as u64 == self.src.len() {
                return self.src.read(start, len);
            }
        }
        // Up to `endstream`, the line end before it dropped.
        let mut data = Vec::new();
        let mut pos = start;
        loop {
            let chunk = self.src.read(pos, 1 << 20)?;
            if chunk.is_empty() {
                return Ok(data);
            }
            let from = data.len().saturating_sub(16);
            data.extend_from_slice(&chunk);
            if let Some(at) = find(&data[from..], b"endstream") {
                let mut end = from + at;
                if end > 0 && data[end - 1] == b'\n' {
                    end -= 1;
                }
                if end > 0 && data[end - 1] == b'\r' {
                    end -= 1;
                }
                data.truncate(end);
                return Ok(data);
            }
            pos += chunk.len() as u64;
            if data.len() > MAX_CHUNK * 4 {
                return bad("a stream with no end");
            }
        }
    }

    /// The cross-reference sections from `startxref` back through `/Prev`;
    /// a newer section's entries win.
    fn load_xref(&mut self) -> Result<(), Error> {
        let len = self.src.len();
        let tail_at = len.saturating_sub(2048);
        let tail = self.src.read(tail_at, 2048)?;
        let at = rfind(&tail, b"startxref").ok_or(Error::Bad("no startxref".into()))?;
        let mut lex = Lexer::new(&tail[at + 9..]);
        let Ok(Tok::Int(mut next)) = lex.token() else { return bad("no startxref offset") };
        let mut seen = HashSet::new();
        let mut first = true;
        while next > 0 && (next as u64) < len && seen.insert(next) {
            let trailer = self.xref_section(next as u64)?;
            if let Some(stm) = trailer.get("XRefStm").and_then(Obj::as_int)
                && stm > 0
                && seen.insert(stm)
            {
                let _ = self.xref_section(stm as u64);
            }
            next = trailer.get("Prev").and_then(Obj::as_int).unwrap_or(0);
            if first {
                self.trailer = trailer;
                first = false;
            }
        }
        if first {
            return bad("no cross-reference section");
        }
        Ok(())
    }

    /// One section, a table or a stream; its trailer.
    fn xref_section(&mut self, offset: u64) -> Result<Dict, Error> {
        let head = self.src.read(offset, 32)?;
        let skip = head.iter().position(|b| !b" \r\n\t\x0c\0".contains(b)).unwrap_or(0);
        if head[skip..].starts_with(b"xref") {
            return self.xref_table(offset + skip as u64 + 4);
        }
        let (_, obj) = self.read_indirect(offset)?;
        let Obj::Stream(stream) = obj else { return bad("the cross-reference stream is not a stream") };
        let data = self.decode(&stream)?;
        let w: Vec<usize> = stream.dict.get("W").and_then(Obj::as_array).unwrap_or(&[]).iter().map(|v| v.as_int().unwrap_or(0).clamp(0, 8) as usize).collect();
        if w.len() < 3 {
            return bad("a cross-reference stream without /W");
        }
        let size = stream.dict.get("Size").and_then(Obj::as_int).unwrap_or(0);
        let index: Vec<i64> = match stream.dict.get("Index").and_then(Obj::as_array) {
            Some(a) => a.iter().filter_map(Obj::as_int).collect(),
            None => vec![0, size],
        };
        let row = w[0] + w[1] + w[2];
        let field = |bytes: &[u8]| bytes.iter().fold(0u64, |a, &b| (a << 8) | b as u64);
        let mut at = 0;
        for pair in index.as_chunks::<2>().0 {
            let (start, count) = (pair[0].max(0) as u64, pair[1].max(0) as u64);
            for i in 0..count {
                if row == 0 || at + row > data.len() {
                    break;
                }
                let r = &data[at..at + row];
                at += row;
                let kind = if w[0] == 0 { 1 } else { field(&r[..w[0]]) };
                let b = field(&r[w[0]..w[0] + w[1]]);
                let c = field(&r[w[0] + w[1]..]);
                let num = (start + i) as u32;
                let entry = match kind {
                    1 => Entry::At(b),
                    2 => Entry::InStream(b as u32, c as u32),
                    _ => continue,
                };
                self.xref.entry(num).or_insert(entry);
            }
        }
        Ok(stream.dict)
    }

    /// A table after the keyword `xref`, then `trailer << … >>`.
    fn xref_table(&mut self, offset: u64) -> Result<Dict, Error> {
        let mut size = 64 << 10;
        loop {
            let chunk = self.src.read(offset, size)?;
            let whole = offset + chunk.len() as u64 >= self.src.len();
            let mut lex = Lexer::new(&chunk);
            let mut entries = Vec::new();
            let parsed = (|| -> Result<Dict, PErr> {
                loop {
                    match lex.token()? {
                        Tok::Kw(b"trailer") => {
                            return match parse(&mut lex)? {
                                Obj::Dict(d) => Ok(d),
                                _ => Err(PErr::Bad("no trailer dictionary")),
                            };
                        }
                        Tok::Int(start) => {
                            let Tok::Int(count) = lex.token()? else { return Err(PErr::Bad("no count")) };
                            for i in 0..count.max(0) {
                                let (Tok::Int(off), Tok::Int(_gen), kind) = (lex.token()?, lex.token()?, lex.token()?) else {
                                    return Err(PErr::Bad("bad entry"));
                                };
                                if kind == Tok::Kw(b"n") && off > 0 {
                                    entries.push(((start + i) as u32, off as u64));
                                }
                            }
                        }
                        _ => return Err(PErr::Bad("bad table")),
                    }
                }
            })();
            match parsed {
                Ok(trailer) => {
                    for (num, off) in entries {
                        self.xref.entry(num).or_insert(Entry::At(off));
                    }
                    return Ok(trailer);
                }
                Err(PErr::Short) if !whole && size < MAX_CHUNK => size *= 4,
                Err(e) => return bad(format!("cross-reference table: {e:?}")),
            }
        }
    }

    /// Every `num gen obj` of the file (a later one wins, as an update's),
    /// the objects of the object streams, and a trailer: the last
    /// `trailer` dictionary, else a cross-reference stream's, else one
    /// naming the catalog.
    fn scan(&mut self) -> Result<(), Error> {
        let len = self.src.len();
        let mut found: HashMap<u32, Entry> = HashMap::new();
        let mut trailer_at = None;
        let mut pos = 0u64;
        const STEP: usize = 4 << 20;
        while pos < len {
            let chunk = self.src.read(pos, STEP + 64)?;
            let end = chunk.len().min(STEP);
            let mut i = 0;
            while let Some(at) = find(&chunk[i..end], b"obj") {
                let k = i + at;
                i = k + 3;
                if chunk.get(k + 3).is_some_and(|b| is_regular(*b)) || k > 0 && !is_white(chunk[k - 1]) {
                    continue;
                }
                // Back over `gen` and `num`.
                let mut j = k;
                while j > 0 && is_white(chunk[j - 1]) {
                    j -= 1;
                }
                let gen_end = j;
                while j > 0 && chunk[j - 1].is_ascii_digit() {
                    j -= 1;
                }
                if j == gen_end || j == 0 || !is_white(chunk[j - 1]) {
                    continue;
                }
                while j > 0 && is_white(chunk[j - 1]) {
                    j -= 1;
                }
                let num_end = j;
                while j > 0 && chunk[j - 1].is_ascii_digit() {
                    j -= 1;
                }
                if j == num_end || (j > 0 && is_regular(chunk[j - 1])) {
                    continue;
                }
                if let Ok(num) = std::str::from_utf8(&chunk[j..num_end]).unwrap_or("").parse::<u32>() {
                    found.insert(num, Entry::At(pos + j as u64));
                }
            }
            let mut i = 0;
            while let Some(at) = find(&chunk[i..end], b"trailer") {
                trailer_at = Some(pos + (i + at) as u64 + 7);
                i += at + 7;
            }
            pos += end as u64;
        }
        self.scanned = Some(found.clone());
        if self.trailer.get("Root").is_none()
            && let Some(at) = trailer_at
        {
            let chunk = self.src.read(at, 64 << 10)?;
            if let Ok(Obj::Dict(d)) = parse(&mut Lexer::new(&chunk))
                && d.get("Root").is_some()
            {
                self.trailer = d;
            }
        }
        // The object streams' objects, where nothing outside has the number.
        let mut nums: Vec<u32> = found.keys().copied().collect();
        nums.sort_unstable();
        let mut catalog = None;
        for num in nums {
            let Some(Entry::At(at)) = found.get(&num).copied() else { continue };
            let head = self.src.read(at, 512)?;
            let is_stm = find(&head, b"/ObjStm").is_some();
            let is_xref = find(&head, b"/XRef").is_some();
            let is_catalog = find(&head, b"/Catalog").is_some();
            if !(is_stm || is_xref || is_catalog) {
                continue;
            }
            let Ok((_, obj)) = self.read_indirect(at) else { continue };
            if is_xref
                && self.trailer.get("Root").is_none()
                && let Some(d) = obj.as_dict()
                && d.get("Root").is_some()
            {
                self.trailer = d.clone();
            }
            if is_catalog && obj.as_dict().and_then(|d| d.get("Type")).is_some_and(|t| t.is_name("Catalog")) {
                catalog = Some(num);
            }
            if is_stm && let Ok(stm) = self.object_stream(num) {
                for (index, (n, _)) in stm.objects.iter().enumerate() {
                    if let Some(s) = self.scanned.as_mut() {
                        s.entry(*n).or_insert(Entry::InStream(num, index as u32));
                    }
                }
            }
        }
        if self.trailer.get("Root").is_none() {
            match catalog {
                Some(num) => self.trailer.0.push((b"Root".to_vec(), Obj::Ref(num, 0))),
                None => {
                    // A catalog inside an object stream.
                    let nums: Vec<u32> = self.scanned.as_ref().map(|s| s.keys().copied().collect()).unwrap_or_default();
                    for num in nums {
                        if let Ok(obj) = self.get(num)
                            && obj.as_dict().and_then(|d| d.get("Type")).is_some_and(|t| t.is_name("Catalog"))
                        {
                            self.trailer.0.push((b"Root".to_vec(), Obj::Ref(num, 0)));
                            break;
                        }
                    }
                }
            }
        }
        if self.trailer.get("Root").is_none() {
            return bad("no document catalog found");
        }
        Ok(())
    }
}

trait ShareAll {
    fn share_mode_all(&mut self) -> &mut Self;
}

impl ShareAll for std::fs::OpenOptions {
    /// Every sharing flag, as the engine opens files: no lock on them.
    #[cfg(windows)]
    fn share_mode_all(&mut self) -> &mut Self {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE
        self.share_mode(0x7)
    }

    #[cfg(not(windows))]
    fn share_mode_all(&mut self) -> &mut Self {
        self
    }
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

fn rfind(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).rposition(|w| w == needle)
}

fn is_white(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\r' | b'\n' | b'\x0c' | b'\0')
}

fn is_delimiter(b: u8) -> bool {
    matches!(b, b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%')
}

fn is_regular(b: u8) -> bool {
    !is_white(b) && !is_delimiter(b)
}

/// Zlib, else raw deflate; a damaged stream gives what came out of it.
fn inflate(data: &[u8]) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    let mut z = flate2::read::ZlibDecoder::new(data);
    let ok = read_some(&mut z, &mut out);
    if ok || !out.is_empty() {
        return Ok(out);
    }
    let mut d = flate2::read::DeflateDecoder::new(data);
    read_some(&mut d, &mut out);
    if out.is_empty() && !data.is_empty() {
        return bad("the Flate data cannot be read");
    }
    Ok(out)
}

/// Reads until the end or an error; whether it ended cleanly.
fn read_some(r: &mut impl Read, out: &mut Vec<u8>) -> bool {
    let mut buf = [0u8; 64 << 10];
    loop {
        match r.read(&mut buf) {
            Ok(0) => return true,
            Ok(n) => out.extend_from_slice(&buf[..n]),
            Err(_) => return false,
        }
    }
}

/// The PNG and TIFF predictors of `/DecodeParms`.
fn predict(data: Vec<u8>, params: Option<&Dict>) -> Result<Vec<u8>, Error> {
    let Some(p) = params else { return Ok(data) };
    let predictor = p.get("Predictor").and_then(Obj::as_int).unwrap_or(1);
    if predictor < 2 {
        return Ok(data);
    }
    let colors = p.get("Colors").and_then(Obj::as_int).unwrap_or(1).clamp(1, 32) as usize;
    let bits = p.get("BitsPerComponent").and_then(Obj::as_int).unwrap_or(8).clamp(1, 16) as usize;
    let columns = p.get("Columns").and_then(Obj::as_int).unwrap_or(1).clamp(1, 1 << 24) as usize;
    let bpp = (colors * bits).div_ceil(8).max(1);
    let row = (colors * bits * columns).div_ceil(8);
    if predictor == 2 {
        if bits != 8 {
            return bad("TIFF prediction other than 8 bits");
        }
        let mut out = data;
        for line in out.chunks_mut(row) {
            for i in bpp..line.len() {
                line[i] = line[i].wrapping_add(line[i - bpp]);
            }
        }
        return Ok(out);
    }
    let mut out = Vec::with_capacity(data.len());
    let mut prev = vec![0u8; row];
    for line in data.chunks(row + 1) {
        if line.len() < 2 {
            break;
        }
        let kind = line[0];
        let mut cur = line[1..].to_vec();
        cur.resize(row, 0);
        for i in 0..row {
            let left = if i >= bpp { cur[i - bpp] } else { 0 };
            let up = prev[i];
            let up_left = if i >= bpp { prev[i - bpp] } else { 0 };
            cur[i] = cur[i].wrapping_add(match kind {
                1 => left,
                2 => up,
                3 => ((left as u16 + up as u16) / 2) as u8,
                4 => {
                    let pa = (up as i16 - up_left as i16).abs();
                    let pb = (left as i16 - up_left as i16).abs();
                    let pc = (left as i16 + up as i16 - 2 * up_left as i16).abs();
                    if pa <= pb && pa <= pc {
                        left
                    } else if pb <= pc {
                        up
                    } else {
                        up_left
                    }
                }
                _ => 0,
            });
        }
        out.extend_from_slice(&cur);
        prev = cur;
    }
    Ok(out)
}

fn ascii_hex(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() / 2);
    let mut high: Option<u8> = None;
    for &b in data {
        if b == b'>' {
            break;
        }
        let v = match b {
            b'0'..=b'9' => b - b'0',
            b'a'..=b'f' => b - b'a' + 10,
            b'A'..=b'F' => b - b'A' + 10,
            _ => continue,
        };
        match high.take() {
            Some(h) => out.push(h << 4 | v),
            None => high = Some(v),
        }
    }
    if let Some(h) = high {
        out.push(h << 4);
    }
    out
}

fn ascii85(data: &[u8]) -> Result<Vec<u8>, Error> {
    let mut out = Vec::with_capacity(data.len() * 4 / 5);
    let mut group = [0u8; 5];
    let mut n = 0;
    let body = data.strip_prefix(b"<~").unwrap_or(data);
    for &b in body {
        match b {
            b'~' => break,
            b'z' if n == 0 => out.extend_from_slice(&[0; 4]),
            b'!'..=b'u' => {
                group[n] = b - b'!';
                n += 1;
                if n == 5 {
                    let v = group.iter().fold(0u64, |a, &d| a * 85 + d as u64);
                    if v > u32::MAX as u64 {
                        return bad("bad ASCII85 data");
                    }
                    out.extend_from_slice(&(v as u32).to_be_bytes());
                    n = 0;
                }
            }
            _ => {}
        }
    }
    if n > 1 {
        for g in group.iter_mut().skip(n) {
            *g = 84;
        }
        let v = group.iter().fold(0u64, |a, &d| a * 85 + d as u64) as u32;
        out.extend_from_slice(&v.to_be_bytes()[..n - 1]);
    }
    Ok(out)
}

#[derive(Debug, PartialEq)]
enum PErr {
    /// The data ended inside the object: a longer read may do.
    Short,
    Bad(&'static str),
}

#[derive(Debug, PartialEq)]
enum Tok<'a> {
    Int(i64),
    Real(f64),
    Name(Vec<u8>),
    Str(Vec<u8>),
    DictOpen,
    DictClose,
    ArrOpen,
    ArrClose,
    Kw(&'a [u8]),
}

struct Lexer<'a> {
    s: &'a [u8],
    pos: usize,
}

impl<'a> Lexer<'a> {
    fn new(s: &'a [u8]) -> Lexer<'a> {
        Lexer { s, pos: 0 }
    }

    fn skip_white(&mut self) {
        while self.pos < self.s.len() {
            let b = self.s[self.pos];
            if is_white(b) {
                self.pos += 1;
            } else if b == b'%' {
                while self.pos < self.s.len() && self.s[self.pos] != b'\n' && self.s[self.pos] != b'\r' {
                    self.pos += 1;
                }
            } else {
                break;
            }
        }
    }

    fn token(&mut self) -> Result<Tok<'a>, PErr> {
        self.skip_white();
        let s = self.s;
        let Some(&b) = s.get(self.pos) else { return Err(PErr::Short) };
        match b {
            b'<' if s.get(self.pos + 1) == Some(&b'<') => {
                self.pos += 2;
                Ok(Tok::DictOpen)
            }
            b'>' if s.get(self.pos + 1) == Some(&b'>') => {
                self.pos += 2;
                Ok(Tok::DictClose)
            }
            b'>' => {
                self.pos += 1;
                Err(PErr::Bad("stray >"))
            }
            b'[' => {
                self.pos += 1;
                Ok(Tok::ArrOpen)
            }
            b']' => {
                self.pos += 1;
                Ok(Tok::ArrClose)
            }
            b'<' => {
                let end = s[self.pos..].iter().position(|&c| c == b'>').ok_or(PErr::Short)?;
                let hex = ascii_hex(&s[self.pos + 1..self.pos + end]);
                self.pos += end + 1;
                Ok(Tok::Str(hex))
            }
            b'(' => self.literal(),
            b'/' => {
                self.pos += 1;
                let start = self.pos;
                while self.pos < s.len() && is_regular(s[self.pos]) {
                    self.pos += 1;
                }
                if self.pos == s.len() && self.pos > start {
                    return Err(PErr::Short);
                }
                let raw = &s[start..self.pos];
                let mut name = Vec::with_capacity(raw.len());
                let mut i = 0;
                while i < raw.len() {
                    if raw[i] == b'#' && i + 2 < raw.len() && let Ok(v) = u8::from_str_radix(std::str::from_utf8(&raw[i + 1..i + 3]).unwrap_or("zz"), 16) {
                        name.push(v);
                        i += 3;
                    } else {
                        name.push(raw[i]);
                        i += 1;
                    }
                }
                Ok(Tok::Name(name))
            }
            b'{' | b'}' | b')' => {
                self.pos += 1;
                Err(PErr::Bad("unexpected delimiter"))
            }
            _ => {
                let start = self.pos;
                while self.pos < s.len() && is_regular(s[self.pos]) {
                    self.pos += 1;
                }
                if self.pos == s.len() {
                    return Err(PErr::Short);
                }
                let word = &s[start..self.pos];
                if word.iter().all(|c| c.is_ascii_digit() || *c == b'+' || *c == b'-' || *c == b'.') && word.iter().any(u8::is_ascii_digit) {
                    let text = std::str::from_utf8(word).unwrap_or("0");
                    if !word.contains(&b'.')
                        && let Ok(i) = text.parse::<i64>()
                    {
                        return Ok(Tok::Int(i));
                    }
                    // `-.5`, `4.`, and the odd `--2` some writers make.
                    let cleaned = text.trim_start_matches('+');
                    let cleaned = if cleaned.starts_with("--") { &cleaned[1..] } else { cleaned };
                    return Ok(Tok::Real(cleaned.parse::<f64>().unwrap_or(0.0)));
                }
                Ok(Tok::Kw(word))
            }
        }
    }

    /// `( … )` with its escapes and balanced parentheses.
    fn literal(&mut self) -> Result<Tok<'a>, PErr> {
        let s = self.s;
        self.pos += 1;
        let mut out = Vec::new();
        let mut depth = 1;
        while self.pos < s.len() {
            let b = s[self.pos];
            self.pos += 1;
            match b {
                b'(' => {
                    depth += 1;
                    out.push(b);
                }
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        return Ok(Tok::Str(out));
                    }
                    out.push(b);
                }
                b'\\' => {
                    let Some(&e) = s.get(self.pos) else { return Err(PErr::Short) };
                    self.pos += 1;
                    match e {
                        b'n' => out.push(b'\n'),
                        b'r' => out.push(b'\r'),
                        b't' => out.push(b'\t'),
                        b'b' => out.push(8),
                        b'f' => out.push(12),
                        b'\r' => {
                            if s.get(self.pos) == Some(&b'\n') {
                                self.pos += 1;
                            }
                        }
                        b'\n' => {}
                        b'0'..=b'7' => {
                            let mut v = (e - b'0') as u32;
                            for _ in 0..2 {
                                match s.get(self.pos) {
                                    Some(&d @ b'0'..=b'7') => {
                                        v = v * 8 + (d - b'0') as u32;
                                        self.pos += 1;
                                    }
                                    _ => break,
                                }
                            }
                            out.push(v as u8);
                        }
                        other => out.push(other),
                    }
                }
                _ => out.push(b),
            }
        }
        Err(PErr::Short)
    }
}

/// One object; `num gen R` as a reference.
fn parse(lex: &mut Lexer) -> Result<Obj, PErr> {
    parse_depth(lex, 0)
}

fn parse_depth(lex: &mut Lexer, depth: u32) -> Result<Obj, PErr> {
    if depth > 256 {
        return Err(PErr::Bad("nested too deep"));
    }
    match lex.token()? {
        Tok::Int(i) => {
            // `num gen R`?
            let save = lex.pos;
            if i >= 0
                && let Ok(Tok::Int(generation)) = lex.token()
                && generation >= 0
            {
                match lex.token() {
                    Ok(Tok::Kw(b"R")) => return Ok(Obj::Ref(i as u32, generation as u16)),
                    Err(PErr::Short) => return Err(PErr::Short),
                    _ => {}
                }
            }
            lex.pos = save;
            Ok(Obj::Int(i))
        }
        Tok::Real(r) => Ok(Obj::Real(r)),
        Tok::Name(n) => Ok(Obj::Name(n)),
        Tok::Str(s) => Ok(Obj::Str(s)),
        Tok::ArrOpen => {
            let mut items = Vec::new();
            loop {
                let save = lex.pos;
                if lex.token()? == Tok::ArrClose {
                    return Ok(Obj::Array(items));
                }
                lex.pos = save;
                items.push(parse_depth(lex, depth + 1)?);
            }
        }
        Tok::DictOpen => {
            let mut entries = Vec::new();
            loop {
                match lex.token()? {
                    Tok::DictClose => return Ok(Obj::Dict(Dict(entries))),
                    Tok::Name(key) => {
                        let save = lex.pos;
                        // A key with no value before `>>`: null.
                        if lex.token()? == Tok::DictClose {
                            entries.push((key, Obj::Null));
                            return Ok(Obj::Dict(Dict(entries)));
                        }
                        lex.pos = save;
                        let value = parse_depth(lex, depth + 1)?;
                        entries.push((key, value));
                    }
                    _ => return Err(PErr::Bad("a dictionary key is not a name")),
                }
            }
        }
        Tok::Kw(b"true") => Ok(Obj::Bool(true)),
        Tok::Kw(b"false") => Ok(Obj::Bool(false)),
        Tok::Kw(b"null") => Ok(Obj::Null),
        Tok::Kw(_) => Err(PErr::Bad("unexpected keyword")),
        Tok::DictClose | Tok::ArrClose => Err(PErr::Bad("unexpected end")),
    }
}

/// A PDF written in memory with the objects given (bodies without
/// `obj`/`endobj`), a classic cross-reference table and a trailer: for
/// the tests here and in `pdf3d`.
#[cfg(test)]
pub fn write_test_pdf(objects: &[&[u8]], root: u32) -> Vec<u8> {
    let mut out = b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n".to_vec();
    let mut offsets = Vec::new();
    for (i, body) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend_from_slice(body);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for o in offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root {root} 0 R >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1).as_bytes());
    out
}

#[cfg(test)]
pub fn deflate(data: &[u8]) -> Vec<u8> {
    use std::io::Write;
    let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    z.write_all(data).unwrap();
    z.finish().unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obj(text: &str) -> Obj {
        parse(&mut Lexer::new(format!("{text} ").as_bytes())).unwrap()
    }

    #[test]
    fn objects_parse() {
        assert_eq!(obj("12 0 R"), Obj::Ref(12, 0));
        assert_eq!(obj("[1 2 0 R 3.5 -.5]"), Obj::Array(vec![Obj::Int(1), Obj::Ref(2, 0), Obj::Real(3.5), Obj::Real(-0.5)]));
        assert_eq!(obj("(a\\(b\\)c\\101 (d))"), Obj::Str(b"a(b)cA (d)".to_vec()));
        assert_eq!(obj("<48 65 6c6C6f>"), Obj::Str(b"Hello".to_vec()));
        assert_eq!(obj("/A#20B"), Obj::Name(b"A B".to_vec()));
        let d = obj("<</Type/Annot/Rect [0 0 10 20]/F 4/NM (x)/Empty>>");
        let d = d.as_dict().unwrap();
        assert!(d.get("Type").unwrap().is_name("Annot"));
        assert_eq!(d.get("F"), Some(&Obj::Int(4)));
        assert_eq!(d.get("Empty"), Some(&Obj::Null));
        assert_eq!(text_string(b"\xfe\xff\x04\x1f\x00a"), "Пa");
    }

    #[test]
    fn a_file_with_a_table_and_streams_is_read() {
        let data = deflate(b"U3D\0hello");
        let stream = [format!("<< /Length {} /Filter /FlateDecode >>\nstream\n", data.len()).into_bytes(), data, b"\nendstream".to_vec()].concat();
        let pdf = write_test_pdf(&[b"<< /Type /Catalog /Pages 2 0 R >>", b"<< /Type /Pages /Kids [] /Count 0 >>", &stream], 1);
        let mut r = Reader::from_bytes(pdf.clone()).unwrap();
        assert!(r.root().unwrap().get("Type").unwrap().is_name("Catalog"));
        let Obj::Stream(s) = r.get(3).unwrap() else { panic!("not a stream") };
        assert_eq!(r.decode(&s).unwrap(), b"U3D\0hello");
        // Offsets broken: the scan finds the objects.
        let mut broken = pdf.clone();
        let at = rfind(&broken, b"startxref").unwrap();
        broken.truncate(at);
        broken.extend_from_slice(b"startxref\n9\n%%EOF\n");
        let mut r = Reader::from_bytes(broken).unwrap();
        let Obj::Stream(s) = r.get(3).unwrap() else { panic!("not a stream") };
        assert_eq!(r.decode(&s).unwrap(), b"U3D\0hello");
    }

    #[test]
    fn object_and_xref_streams_are_read() {
        // Objects 1–2 in an object stream (3), a cross-reference stream (4).
        let (a, b) = (&b"<< /Type /Catalog /Pages 2 0 R >> "[..], &b"<< /Type /Pages /Kids [] /Count 0 >>"[..]);
        let header = format!("1 0 2 {} ", a.len());
        let first = header.len();
        let body = [header.as_bytes(), a, b].concat();
        let z = deflate(&body);
        let mut out = b"%PDF-1.5\n".to_vec();
        let stm_at = out.len();
        out.extend_from_slice(format!("3 0 obj\n<< /Type /ObjStm /N 2 /First {first} /Length {} /Filter /FlateDecode >>\nstream\n", z.len()).as_bytes());
        out.extend_from_slice(&z);
        out.extend_from_slice(b"\nendstream\nendobj\n");
        let xref_at = out.len();
        // Rows of W [1 4 2], PNG-predicted (Up) with 7 columns.
        let rows: Vec<[u8; 7]> = vec![
            [0, 0, 0, 0, 0, 0xff, 0xff],
            [2, 0, 0, 0, 3, 0, 0],
            [2, 0, 0, 0, 3, 0, 1],
            [1, 0, 0, 0, stm_at as u8, 0, 0],
            [1, 0, 0, (xref_at >> 8) as u8, xref_at as u8, 0, 0],
        ];
        let mut predicted = Vec::new();
        let mut prev = [0u8; 7];
        for r in &rows {
            predicted.push(2);
            for i in 0..7 {
                predicted.push(r[i].wrapping_sub(prev[i]));
            }
            prev = *r;
        }
        let z = deflate(&predicted);
        out.extend_from_slice(format!("4 0 obj\n<< /Type /XRef /Size 5 /W [1 4 2] /Root 1 0 R /Filter /FlateDecode /DecodeParms << /Predictor 12 /Columns 7 >> /Length {} >>\nstream\n", z.len()).as_bytes());
        out.extend_from_slice(&z);
        out.extend_from_slice(format!("\nendstream\nendobj\nstartxref\n{xref_at}\n%%EOF\n").as_bytes());
        let mut r = Reader::from_bytes(out).unwrap();
        assert!(r.xref.len() >= 4, "{:?}", r.xref);
        assert!(r.root().unwrap().get("Type").unwrap().is_name("Catalog"));
        assert!(r.get(2).unwrap().as_dict().unwrap().get("Type").unwrap().is_name("Pages"));
    }

    #[test]
    fn filters_decode() {
        assert_eq!(ascii_hex(b"48 65 6C 6C 6F>"), b"Hello");
        assert_eq!(ascii85(b"<~87cURD]i,\"Ebo80~>").unwrap(), b"Hello World!");
        assert_eq!(ascii85(b"<~87cURD]i,\"Ebo7~>").unwrap(), b"Hello World");
        assert_eq!(inflate(&deflate(b"abc")).unwrap(), b"abc");
    }

    #[test]
    fn encrypted_files_are_refused() {
        let mut pdf = write_test_pdf(&[b"<< /Type /Catalog >>"], 1);
        let at = rfind(&pdf, b"/Root").unwrap();
        pdf.splice(at..at, b"/Encrypt << /Filter /Standard >> ".iter().copied());
        assert!(matches!(Reader::from_bytes(pdf), Err(Error::Encrypted)));
    }
}
